//! Collect script inputs while checking the winning rule forms. The collected
//! calls refer to definitions by name so a body edit need not recheck its callers.
mod branches;
mod calls;
mod declaration;
mod forward;
mod infer;
mod library;
mod parameters;
mod scopes;
mod templates;
mod types;
pub(super) use types::alternatives;

use super::{Block, Checker, EntryMatch, Item, Span, plain, resolve};
use crate::{
    NameScope, ParameterType,
    scope::{ArgumentScope, Context, ScopeSlot, ScopeType, ScriptInput, Slot, SlotOrigin},
};
pub(super) use branches::Branches;
pub(super) use calls::{Call, Inputs as CallInputs, NameSites, Verification};
pub(super) use infer::{Report, infer};
pub(super) use library::{Libraries, libraries};
use pdx_rules::{Expression, Rule, RuleOption, RuleValue, Rules};
use pdxscript::script::syntax::{Entry, Kind, SyntaxNode, Value};
use std::collections::BTreeMap;

pub(super) fn kind_for(category: &str) -> Option<&'static str> {
    match category {
        "trigger" => Some("scripted_trigger"),
        "effect" => Some("scripted_effect"),
        _ => None,
    }
}

pub(super) fn is_script(kind: &str) -> bool {
    matches!(kind, "scripted_trigger" | "scripted_effect")
}

#[derive(Debug, PartialEq, Eq, PartialOrd, Ord, Clone)]
pub(super) struct Key {
    kind: String,
    id: String,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) struct Body {
    augmented: bool,
    key: Key,
    declaration: Option<Box<declaration::Declaration>>,
    constraints: Vec<Constraint>,
    // The source of each constraint that can restrict an incoming slot.
    sites: BTreeMap<usize, crate::Location>,
    parameters: BTreeMap<String, parameters::Parameter>,
    names: Vec<(crate::NameTemplate, crate::Location)>,
    forwards: Vec<forward::Forward>,
}

impl Body {
    pub(super) fn parameter_uses(&self) -> impl Iterator<Item = &crate::Location> {
        self.parameters
            .values()
            .flat_map(|parameter| parameter.uses.iter().map(|site| &site.origin.source))
    }

    fn written(&self, name: &str) -> Option<&declaration::Parameter> {
        self.declaration.as_ref()?.parameters.get(name)
    }

    // Native fallbacks have no argument at the call. A fallback used in a
    // composite name cannot be rewritten as a complete ID either.
    pub(super) fn implicit_names(&self) -> impl Iterator<Item = (String, String)> {
        use crate::NamePart;
        self.names.iter().filter_map(|(template, _)| {
            let parts = &template.pattern.parts;
            if self.declaration.is_some()
                && matches!(parts.as_slice(), [NamePart::Parameter { .. }])
            {
                return None;
            }
            let mut id = String::new();
            for part in parts {
                id.push_str(match part {
                    NamePart::Literal(text) | NamePart::Default(text) => text,
                    NamePart::Parameter { fallback, .. } => fallback.as_ref()?,
                });
            }
            Some((template.kind.clone(), id))
        })
    }

    pub(super) fn has_defaults(&self) -> bool {
        self.declaration.as_ref().is_some_and(|d| {
            d.parameters
                .values()
                .any(|p| p.default.is_some() || !p.native_defaults.is_empty())
        })
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(super) struct ParameterBlock {
    at: usize,
    outer: Option<ScriptInput>,
    or_arm: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Constraint {
    Require(ScriptInput, ScopeType),
    PrevOperand(ScriptInput, ScopeType),
    Parameter(ParameterBlock),
    EndParameter,
    Optional,
    EndOptional,
    Call(Key, Box<Context>),
    Or,
    Arm,
    EndOr,
    EndIf(ScriptInput, String),
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Hint {
    Value(ParameterType),
    Operand(ParameterType, ArgumentScope),
    Scope(usize, ArgumentScope),
    Insertion(String, Slot, NameScope),
    Forward {
        target: Key,
        name: String,
        scope: NameScope,
        bindings: std::sync::Arc<parameters::Bindings>,
    },
}

pub(super) enum Observation {
    Scope(Constraint, Option<Span>),
    Parameter(usize, Hint),
    Name(Box<crate::NameTemplate>, Span),
    Forward(forward::Forward),
}

#[derive(Default)]
pub(super) struct Collector {
    pub observations: Vec<Observation>,
    declaration: Option<Box<declaration::Declaration>>,
    selectors: BTreeMap<usize, (Vec<crate::NamePart>, ArgumentScope)>,
}

pub(super) fn target_arguments(entry: &Entry) -> BTreeMap<String, crate::NamePattern> {
    parameters::Bindings::of(entry).patterns
}

pub(super) fn scalar_arguments(
    entry: &Entry,
    marker: char,
    mut visit: impl FnMut(String, &SyntaxNode),
) {
    if let Some(args) = entry.value().and_then(plain::block)
        && args.syntax().text().contains_char(marker)
    {
        argument_nodes(args.syntax(), |node| {
            if let Some(arg) = Entry::cast(node)
                && let Some(key) = arg.key()
                && let Some(Value::Scalar(value)) = arg.value()
                && value.syntax().text().contains_char(marker)
            {
                visit(plain::text(key.syntax()), value.syntax());
            }
        });
    }
}

// Guards can wrap arguments. A nested argument value is not a second
// argument list, even if it contains script.
fn argument_nodes(block: &SyntaxNode, mut visit: impl FnMut(SyntaxNode)) {
    let mut nodes = block.preorder();
    while let Some(event) = nodes.next() {
        if let rowan::WalkEvent::Enter(node) = event
            && node != *block
            && node.kind() != Kind::Region
        {
            nodes.skip_subtree();
            visit(node);
        }
    }
}

impl Collector {
    pub fn scope(&mut self, constraint: Constraint) {
        self.observations.push(Observation::Scope(constraint, None));
    }

    fn scope_at(&mut self, constraint: Constraint, span: Span) {
        self.observations
            .push(Observation::Scope(constraint, Some(span)));
    }

    pub fn restrict(&mut self, input: &Slot, names: &[String], span: Span) {
        let SlotOrigin::Open(slot) = input.origin else {
            return;
        };
        if names.is_empty() || names.iter().any(|n| matches!(n.as_str(), "any" | "all")) {
            return;
        }
        let ty = if names.iter().any(|n| n == "unknown") {
            ScopeType::Unknown
        } else {
            ScopeType::Types(names.iter().cloned().collect())
        };
        self.scope_at(Constraint::Require(slot, ty), span);
    }

    pub fn unknown(&mut self, input: &Slot) {
        if let SlotOrigin::Open(slot) = input.origin {
            self.scope(Constraint::Require(slot, ScopeType::Unknown));
        }
    }

    fn hint(&mut self, node: &SyntaxNode, hint: Hint) {
        self.observations.push(Observation::Parameter(
            node.text_range().start().into(),
            hint,
        ));
    }

    pub fn parameter(&mut self, key: &SyntaxNode, outer: &Context, or_arm: bool) -> Slot {
        let at = key.text_range().start().into();
        let input = match outer.this.origin {
            SlotOrigin::Open(input) => Some(input),
            _ => None,
        };
        self.hint(key, Hint::Scope(at, outer.argument_scope()));
        if let Some(selector) = self.pattern(plain::text(key).trim_end_matches('?')) {
            self.selectors
                .insert(at, (selector.parts, templates::selector_context(outer)));
        }
        self.scope(Constraint::Parameter(ParameterBlock {
            at,
            outer: input,
            or_arm,
        }));
        Slot {
            origin: SlotOrigin::Open(ScriptInput::Parameter(at)),
            ..Slot::default()
        }
    }

    pub fn entry(
        &mut self,
        rules: &Rules,
        entry: &Entry,
        rule: &Rule,
        forms: &[&Rule],
        scope: &Context,
        inline: bool,
    ) {
        if let Some(key) = entry.key() {
            self.command(rule, &scope.this, key.syntax());
        }
        if !inline && let Some(Value::Scalar(value)) = entry.value() {
            self.operand(rules, value.syntax(), forms, scope);
        }
    }

    fn operand(&mut self, rules: &Rules, value: &SyntaxNode, forms: &[&Rule], scope: &Context) {
        if value.text().contains_char('$') {
            self.name_operand(rules, value, forms, scope);
            self.hint(
                value,
                Hint::Operand(types::forms(rules, forms), scope.argument_scope()),
            );
            return;
        }
        if !forms.iter().all(|form| {
            matches!(
                resolve(rules, form).value,
                RuleValue::Scalar(
                    Expression::Scope(_) | Expression::ScopeGroup(_) | Expression::ScopeField
                )
            )
        }) {
            return;
        }
        let Some(steps) = crate::scope::parse(&rules.scopes, &plain::text(value)) else {
            return;
        };
        // A scope operand reads links in this context without pushing a block.
        let (output, _) = scope.evaluate_links(
            &rules.scopes,
            &steps,
            |_| ScopeType::Unknown,
            |slot, link| {
                self.restrict(slot, &link.input_scopes, value.text_range().into());
            },
        );
        if let SlotOrigin::Open(slot) = output.origin
            && let ParameterType::Scope(ty) = types::forms(rules, forms)
            && ty != ScopeType::Any
        {
            if matches!(steps.as_slice(), [crate::scope::Step::Prev(_)]) {
                self.scope_at(Constraint::PrevOperand(slot, ty), value.text_range().into());
            } else {
                self.scope_at(Constraint::Require(slot, ty), value.text_range().into());
            }
        }
    }

    fn command(&mut self, rule: &Rule, input: &Slot, key: &SyntaxNode) {
        for option in &rule.options {
            if let RuleOption::Scopes(names) = option {
                self.restrict(input, names, key.text_range().into());
            }
        }
    }

    pub fn bare(&mut self, rules: &Rules, node: &SyntaxNode, block: &Block<'_>, scope: &Context) {
        if !node.text().contains_char('$') {
            return;
        }
        if let Some(category) = block.script_category() {
            self.hint(
                node,
                Hint::Insertion(category.into(), scope.this.clone(), self.name_scope(scope)),
            );
        } else {
            self.name_operand(rules, node, &block.bare, scope);
            self.hint(node, Hint::Value(types::forms(rules, &block.bare)));
        }
    }

    pub fn dynamic(&mut self, rules: &Rules, block: &Block<'_>, entry: &Entry, scope: &Context) {
        if let Some(category) = block.script_category() {
            self.command_name(rules, category, entry, scope);
            self.unknown(&scope.this);
            return;
        }
        // A computed field can still tell us the kinds of both substitutions
        // in a pair such as `$RESOURCE$ = $AMOUNT$`.
        let fields: Vec<_> = block
            .fields
            .iter()
            .filter(|field| field.rule.literal_key().is_none())
            .flat_map(|field| field.alternatives.iter().copied())
            .collect();
        if fields.is_empty() {
            return;
        }
        let keys = fields.iter().filter_map(|rule| rule.key.as_ref());
        if let Some(key) = entry.key() {
            self.name_field(rules, key.syntax(), keys.clone(), scope);
            self.hint(key.syntax(), Hint::Value(types::alternatives(rules, keys)));
        }
        if let Some(Value::Scalar(value)) = entry.value() {
            self.name_operand(rules, value.syntax(), &fields, scope);
            self.hint(value.syntax(), Hint::Value(types::forms(rules, &fields)));
        }
    }

    fn bindings(&self, entry: &Entry) -> std::sync::Arc<parameters::Bindings> {
        std::sync::Arc::new(parameters::Bindings::in_region(
            entry,
            &BTreeMap::new(),
            self.declaration.as_deref(),
        ))
    }

    pub fn call(&mut self, kind: &str, id: &str, entry: &Entry, scope: &Context) {
        let target = Key {
            kind: kind.into(),
            id: id.into(),
        };
        let bindings = std::cell::OnceCell::new();
        scalar_arguments(entry, '$', |name, value| {
            self.hint(
                value,
                Hint::Forward {
                    target: target.clone(),
                    name,
                    scope: self.name_scope(scope),
                    bindings: bindings.get_or_init(|| self.bindings(entry)).clone(),
                },
            );
        });
        if let Some(when) = parameters::body_guard(entry.syntax())
            && (bindings.get().is_some()
                || !when.is_empty()
                || entry
                    .value()
                    .and_then(plain::block)
                    .is_some_and(|args| args.syntax().children().any(|n| n.kind() == Kind::Region)))
        {
            let bindings = bindings
                .into_inner()
                .unwrap_or_else(|| self.bindings(entry));
            let command = crate::NamePattern {
                parts: vec![crate::NamePart::Literal(id.into())],
                when,
                commands: BTreeMap::new(),
            };
            self.forward(entry, kind, command, scope, bindings);
        }
        self.scope_at(
            Constraint::Call(target, Box::new(scope.clone())),
            entry.key().unwrap().syntax().text_range().into(),
        );
    }

    pub fn finish(
        mut self,
        kind: &str,
        id: &str,
        item: &Item,
        rules: &[Rule],
        inline_text: &std::collections::HashSet<crate::Location>,
    ) -> Body {
        let mut constraints = Vec::new();
        let mut sites = BTreeMap::new();
        let mut hints = BTreeMap::new();
        let mut names = Vec::new();
        let mut forwards = Vec::new();
        for observation in self.observations {
            match observation {
                Observation::Scope(constraint, span) => {
                    if let Some(span) = span {
                        sites.insert(constraints.len(), item.origin_at(span).source);
                    }
                    constraints.push(constraint);
                }
                Observation::Parameter(offset, hint) => {
                    hints.insert(offset, hint);
                }
                Observation::Name(template, span) => {
                    names.push((*template, item.origin_at(span).source));
                }
                Observation::Forward(call) => forwards.push(call),
            }
        }
        let node = item.syntax();
        let body = Entry::cast(node.clone())
            .and_then(|e| e.value())
            .and_then(plain::block)
            .or_else(|| pdxscript::script::syntax::Function::cast(node)?.body());
        if body.is_none()
            || !rules
                .iter()
                .any(|rule| matches!(rule.value, RuleValue::Block(_)))
        {
            constraints.push(Constraint::Require(
                ScriptInput::Slot(ScopeSlot::This),
                ScopeType::Unknown,
            ));
        }
        Body {
            augmented: item.emission.is_some(),
            key: Key {
                kind: kind.into(),
                id: id.into(),
            },
            constraints,
            sites,
            names,
            forwards,
            parameters: body.map_or_else(BTreeMap::new, |b| {
                parameters::collect(
                    item,
                    b.syntax(),
                    hints,
                    inline_text,
                    self.declaration.as_deref_mut(),
                )
            }),
            declaration: self.declaration,
        }
    }
}

fn switch_selector(node: &SyntaxNode) -> Option<(Entry, String, Span)> {
    let mut selectors = node.children().filter_map(Entry::cast).filter(|entry| {
        entry
            .key()
            .is_some_and(|key| plain::text(key.syntax()).eq_ignore_ascii_case("trigger"))
    });
    let selector = selectors.next()?;
    if selectors.next().is_some() || selector.operator()?.syntax().text() != "=" {
        return None;
    }
    let Value::Scalar(value) = selector.value()? else {
        return None;
    };
    let id = plain::text(value.syntax());
    if id.contains('@') {
        return None;
    }
    Some((selector, id, value.syntax().text_range().into()))
}

impl<'r> Checker<'r> {
    // The selector runs on the enclosing scope before a case can be chosen.
    // Its name is a field value, so the normal command walk won't see it.
    pub(super) fn check_switch(&mut self, node: &SyntaxNode) {
        let Some((selector, id, span)) = switch_selector(node) else {
            if let Some(script) = &mut self.script {
                script.unknown(&self.scope.this);
            }
            return;
        };
        if id.contains('$') {
            if let Some(script) = &mut self.script
                && let Some(Value::Scalar(value)) = selector.value()
            {
                script.template(
                    value.syntax(),
                    "scripted_trigger".into(),
                    crate::NameRole::Command {
                        scope: vec![script.name_scope(&self.scope)],
                        operand: None,
                    },
                    &id,
                );
                script.unknown(&self.scope.this);
            }
            return;
        }
        if let Some(forms) = self
            .aliases
            .get("trigger")
            .and_then(|a| a.literal.get(&id.to_ascii_lowercase()))
        {
            // A switch does not select a particular overload of a built-in.
            if let Some(script) = &mut self.script
                && let Some(Value::Scalar(value)) = selector.value()
            {
                script.scope(Constraint::Or);
                for form in forms {
                    script.scope(Constraint::Arm);
                    script.command(form, &self.scope.this, value.syntax());
                }
                script.scope(Constraint::EndOr);
            }
            return;
        }
        let kind = "scripted_trigger";
        if let Some(script) = &mut self.script {
            let key = Key {
                kind: kind.into(),
                id: id.clone(),
            };
            script.scope_at(
                Constraint::Call(key, Box::new(self.scope.clone())),
                span.clone(),
            );
        }
        if self.known(kind, None, &id) {
            self.record_script_call(kind, &id, &selector, span);
        }
    }

    pub(super) fn script_operator(
        &mut self,
        block: &Block<'r>,
        key: &SyntaxNode,
        operator: &SyntaxNode,
        value: &SyntaxNode,
    ) {
        let name = plain::text(key);
        let (matched, _) = self.match_entry(
            block,
            &name,
            &name.to_ascii_lowercase(),
            super::KeyMatch::Shape,
        );
        let forms = match matched {
            EntryMatch::Field { index, mut aliases } => {
                aliases.extend_from_slice(&block.fields[index].alternatives);
                aliases
            }
            EntryMatch::Forms(forms) => forms,
            _ => Vec::new(),
        };
        let script = self.script.as_mut().unwrap();
        script.hint(operator, Hint::Value(ParameterType::Token));
        if let Some(rule) = forms.first() {
            script.command(rule, &self.scope.this, key);
            if value.kind() == Kind::Scalar {
                script.operand(self.rules, value, &forms, &self.scope);
            }
        }
    }
}

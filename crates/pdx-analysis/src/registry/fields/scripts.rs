//! Collect script inputs while checking the winning rule forms. The collected
//! calls refer to definitions by name so a body edit need not recheck its callers.
mod branches;
mod infer;
mod parameters;
mod scopes;
mod types;

use super::{Aliases, Block, Checker, EntryMatch, Item, plain, resolve};
use crate::{
    ParameterType,
    scope::{Context, ScopeSlot, ScopeType, ScriptInput, Slot, SlotOrigin},
};
pub(super) use branches::Branches;
pub(super) use infer::{Report, infer};
use pdx_rules::{Expression, Rule, RuleOption, RuleValue, Rules};
use pdxscript::script::syntax::{Entry, Kind, SyntaxNode, Value};
use std::collections::BTreeMap;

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
    key: Key,
    constraints: Vec<Constraint>,
    parameters: BTreeMap<String, parameters::Parameter>,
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
    Scope(usize),
    Insertion(String, Slot),
    Forward(Key, String),
}

pub(super) enum Observation {
    Scope(Constraint),
    Parameter(usize, Hint),
}

#[derive(Default)]
pub(super) struct Collector {
    pub observations: Vec<Observation>,
}

pub(super) fn scalar_arguments(
    entry: &Entry,
    marker: char,
    mut visit: impl FnMut(String, &SyntaxNode),
) {
    if let Some(args) = entry.value().and_then(plain::block)
        && args.syntax().text().contains_char(marker)
    {
        // Guards can wrap arguments. A nested argument value is not
        // another argument list, even if it contains script.
        let mut nodes = args.syntax().preorder();
        while let Some(event) = nodes.next() {
            let rowan::WalkEvent::Enter(node) = event else {
                continue;
            };
            if matches!(node.kind(), Kind::Block | Kind::Region) {
                continue;
            }
            nodes.skip_subtree();
            if let Some(arg) = Entry::cast(node)
                && let Some(key) = arg.key()
                && let Some(Value::Scalar(value)) = arg.value()
                && value.syntax().text().contains_char(marker)
            {
                visit(plain::text(key.syntax()), value.syntax());
            }
        }
    }
}

impl Collector {
    pub fn scope(&mut self, constraint: Constraint) {
        self.observations.push(Observation::Scope(constraint));
    }

    pub fn restrict(&mut self, input: &Slot, names: &[String]) {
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
        self.scope(Constraint::Require(slot, ty));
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

    pub fn parameter(&mut self, key: &SyntaxNode, outer: &Slot, or_arm: bool) -> Slot {
        let at = key.text_range().start().into();
        let input = match outer.origin {
            SlotOrigin::Open(input) => Some(input),
            _ => None,
        };
        self.hint(key, Hint::Scope(at));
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
    ) {
        self.command(rule, &scope.this);
        if let Some(Value::Scalar(value)) = entry.value() {
            self.operand(rules, value.syntax(), forms, scope);
        }
    }

    fn operand(&mut self, rules: &Rules, value: &SyntaxNode, forms: &[&Rule], scope: &Context) {
        if value.text().contains_char('$') {
            self.hint(value, Hint::Value(types::forms(rules, forms)));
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
        let (output, _) = scope.evaluate_links(&rules.scopes, &steps, None, |slot, link| {
            self.restrict(slot, &link.input_scopes);
        });
        if let SlotOrigin::Open(slot) = output.origin
            && let ParameterType::Scope(ty) = types::forms(rules, forms)
            && ty != ScopeType::Any
        {
            if matches!(steps.as_slice(), [crate::scope::Step::Prev(_)]) {
                self.scope(Constraint::PrevOperand(slot, ty));
            } else {
                self.scope(Constraint::Require(slot, ty));
            }
        }
    }

    fn command(&mut self, rule: &Rule, input: &Slot) {
        for option in &rule.options {
            if let RuleOption::Scopes(names) = option {
                self.restrict(input, names);
            }
        }
    }

    // The selector runs on the enclosing scope before a case can be chosen.
    // Its name is a field value, so the normal command walk won't see it.
    pub fn switch(&mut self, node: &SyntaxNode, aliases: Option<&Aliases>, scope: &Context) {
        let mut selectors = node.children().filter_map(Entry::cast).filter(|entry| {
            entry
                .key()
                .is_some_and(|key| plain::text(key.syntax()).eq_ignore_ascii_case("trigger"))
        });
        let Some(selector) = selectors.next() else {
            return self.unknown(&scope.this);
        };
        if selectors.next().is_some()
            || selector
                .operator()
                .is_none_or(|op| op.syntax().text() != "=")
        {
            return self.unknown(&scope.this);
        }
        let Some(Value::Scalar(value)) = selector.value() else {
            return self.unknown(&scope.this);
        };
        let id = plain::text(value.syntax());
        if id.contains(['$', '@']) {
            return self.unknown(&scope.this);
        }
        if let Some(forms) = aliases.and_then(|a| a.literal.get(&id.to_ascii_lowercase())) {
            // The switch does not single out one of several rule forms.
            self.scope(Constraint::Or);
            for form in forms {
                self.scope(Constraint::Arm);
                self.command(form, &scope.this);
            }
            self.scope(Constraint::EndOr);
        } else {
            let key = Key {
                kind: "scripted_trigger".into(),
                id,
            };
            self.scope(Constraint::Call(key, Box::new(scope.clone())));
        }
    }

    pub fn bare(&mut self, rules: &Rules, node: &SyntaxNode, block: &Block<'_>, input: &Slot) {
        if !node.text().contains_char('$') {
            return;
        }
        if let Some(category) = block.script_category() {
            self.hint(node, Hint::Insertion(category.into(), input.clone()));
        } else {
            self.hint(node, Hint::Value(types::forms(rules, &block.bare)));
        }
    }

    pub fn dynamic(&mut self, rules: &Rules, block: &Block<'_>, entry: &Entry, input: &Slot) {
        if block.script_category().is_some() {
            self.unknown(input);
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
            self.hint(key.syntax(), Hint::Value(types::alternatives(rules, keys)));
        }
        if let Some(Value::Scalar(value)) = entry.value() {
            self.hint(value.syntax(), Hint::Value(types::forms(rules, &fields)));
        }
    }

    pub fn call(&mut self, kind: &str, id: &str, entry: &Entry, scope: &Context) {
        let target = Key {
            kind: kind.into(),
            id: id.into(),
        };
        scalar_arguments(entry, '$', |name, value| {
            self.hint(value, Hint::Forward(target.clone(), name));
        });
        self.scope(Constraint::Call(target, Box::new(scope.clone())));
    }

    pub fn finish(self, kind: &str, id: &str, item: &Item, rules: &[Rule]) -> Body {
        let mut constraints = Vec::new();
        let mut hints = BTreeMap::new();
        for observation in self.observations {
            match observation {
                Observation::Scope(constraint) => constraints.push(constraint),
                Observation::Parameter(offset, hint) => {
                    hints.insert(offset, hint);
                }
            }
        }
        let body = Entry::cast(item.syntax())
            .and_then(|e| e.value())
            .and_then(plain::block);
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
            key: Key {
                kind: kind.into(),
                id: id.into(),
            },
            constraints,
            parameters: body.map_or_else(BTreeMap::new, |b| {
                parameters::collect(item, b.syntax(), hints)
            }),
        }
    }
}

impl<'r> Checker<'r> {
    pub(super) fn script_operator(
        &mut self,
        block: &Block<'r>,
        name: &str,
        operator: &SyntaxNode,
        value: &SyntaxNode,
    ) {
        let (matched, _) = self.match_entry(block, name, &name.to_ascii_lowercase());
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
            script.command(rule, &self.scope.this);
            if value.kind() == Kind::Scalar {
                script.operand(self.rules, value, &forms, &self.scope);
            }
        }
    }
}

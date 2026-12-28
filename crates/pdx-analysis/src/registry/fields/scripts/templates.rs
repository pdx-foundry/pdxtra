//! Only names selected by a field rule (or a trigger/effect position) are
//! templates. Substitution composes name fragments, never executable script.
use super::{Collector, Context, Observation, parameters, plain, resolve};
use crate::{
    NameAlternative as Alternative, NamePart, NamePattern, NameRole, NameScope, NameTemplate,
    scope::{ArgumentScope, ScopeBinding, ScriptInput, SlotOrigin},
};
use pdx_rules::{Expression as E, Rule, RuleValue, Rules};
use pdxscript::script::{
    is_param_name,
    syntax::{Entry, SyntaxNode, Value},
};
use std::collections::BTreeMap;

impl NamePattern {
    pub(in crate::registry::fields) fn parse(text: &str) -> Option<Self> {
        // In particular, never retain a quoted condition, an operator or
        // arbitrary text from a call argument or a parameter fallback.
        if text.starts_with('@')
            || text.contains(|c: char| c.is_whitespace() || "{}[]<>=!\"#".contains(c))
        {
            return None;
        }
        let mut parts = Vec::new();
        let mut rest = text;
        while let Some((prefix, tail)) = rest.split_once('$') {
            let (parameter, suffix) = tail.split_once('$')?;
            let (name, fallback) = parameter
                .split_once('|')
                .map_or((parameter, None), |(name, value)| {
                    (name, Some(value.to_owned()))
                });
            if !is_param_name(name) {
                return None;
            }
            if !prefix.is_empty() {
                parts.push(NamePart::Literal(prefix.into()));
            }
            parts.push(NamePart::Parameter {
                name: name.into(),
                fallback,
            });
            rest = suffix;
        }
        if !rest.is_empty() {
            parts.push(NamePart::Literal(rest.into()));
        }
        Some(Self {
            parts,
            when: BTreeMap::new(),
            commands: BTreeMap::new(),
        })
    }

    pub(super) fn has_parameter(&self) -> bool {
        self.parts
            .iter()
            .any(|part| matches!(part, NamePart::Parameter { .. }))
    }
}

pub(super) fn scalar_forms<'a>(
    rules: &'a Rules,
    forms: impl Iterator<Item = &'a Rule>,
) -> impl Iterator<Item = &'a E> {
    forms.filter_map(|form| match &resolve(rules, form).value {
        RuleValue::Scalar(expr) => Some(expr),
        _ => None,
    })
}

// The same field can accept a flag, a definition, a scope or a fixed word.
// Keep those alternatives together until the complete spelling is known.
fn name_kind<'a>(rules: &Rules, forms: impl Iterator<Item = &'a E>) -> Option<(String, NameRole)> {
    let mut sets = Vec::new();
    let mut alternatives = Vec::new();
    for expr in forms {
        let choice = match expr {
            E::ValueSet(name) => {
                sets.push(name.clone());
                continue;
            }
            E::Value(name) => Alternative::Set(name.clone()),
            E::Kind { name, subtype } if super::super::references::checks_kind(rules, name) => {
                Alternative::Id(
                    subtype
                        .as_ref()
                        .map_or_else(|| name.clone(), |sub| format!("{name}.{sub}")),
                )
            }
            E::Enum(name) if rules.complex_enums.contains_key(name) => {
                Alternative::Id(name.clone())
            }
            E::Localisation | E::LocalisationSynced | E::LocalisationInline => {
                Alternative::Id(crate::localization::KEY.into())
            }
            E::Literal(word) => Alternative::Literal(word.clone()),
            E::Scope(_) | E::ScopeGroup(_) | E::ScopeField => Alternative::Scope,
            // An unrestricted form means the reference is not required.
            E::Scalar | E::Icon(_) | E::Filepath(_) => return None,
            _ => continue,
        };
        if !alternatives.contains(&choice) {
            alternatives.push(choice);
        }
    }
    if !sets.is_empty() {
        return Some((sets.remove(0), NameRole::Set(sets)));
    }
    if let Some(i) = alternatives
        .iter()
        .position(|a| matches!(a, Alternative::Set(_)))
        && let Alternative::Set(name) = alternatives.remove(i)
    {
        return Some((name, NameRole::Read(alternatives)));
    }
    let i = alternatives
        .iter()
        .position(|a| matches!(a, Alternative::Id(_)))?;
    let Alternative::Id(name) = alternatives.remove(i) else {
        unreachable!()
    };
    Some((name, NameRole::Reference(alternatives)))
}

// Keep the selector identity only while walking the source. Replace its
// token offset with a local index before putting a scope in any template.
pub(super) fn selector_context(scope: &Context) -> ArgumentScope {
    let mut context = scope.argument_scope();
    for (&slot, binding) in &mut context.slots {
        if let SlotOrigin::Open(ScriptInput::Parameter(at)) | SlotOrigin::EventTarget(at) =
            scope.slot(slot).origin
        {
            *binding = ScopeBinding::Selector(at);
        }
    }
    context
}

impl Collector {
    pub(super) fn pattern(&self, text: &str) -> Option<NamePattern> {
        let mut pattern = NamePattern::parse(text)?;
        self.apply_defaults(&mut pattern);
        Some(pattern)
    }

    // Saves depend on script inference. Retain only the target name here,
    // then evaluate it alongside parameter selectors when checking the call.
    pub(in crate::registry::fields) fn target_selector(
        &mut self,
        at: usize,
        name: &str,
    ) -> Option<SlotOrigin> {
        let target = self.pattern(&format!("event_target:{name}"))?;
        self.selectors
            .insert(at, (target.parts, ArgumentScope::default()));
        Some(SlotOrigin::EventTarget(at))
    }

    pub(super) fn name_scope(&self, scope: &Context) -> NameScope {
        let mut context = selector_context(scope);
        let mut inputs = BTreeMap::new();
        let mut pending = vec![&context];
        while let Some(at) = pending.pop() {
            for binding in at.slots.values() {
                if let ScopeBinding::Selector(offset) = binding
                    && let Some(selector) = self.selectors.get(offset)
                    && inputs.insert(*offset, selector).is_none()
                {
                    pending.push(&selector.1);
                }
            }
        }
        let indices: BTreeMap<_, _> = inputs.keys().enumerate().map(|(i, &at)| (at, i)).collect();
        let reindex = |at: &mut ArgumentScope| {
            for binding in at.slots.values_mut() {
                if let ScopeBinding::Selector(offset) = binding {
                    *binding = indices.get(offset).copied().map_or(
                        ScopeBinding::Fixed(crate::scope::ScopeType::Unknown),
                        ScopeBinding::Selector,
                    );
                }
            }
        };
        reindex(&mut context);
        let selectors = inputs
            .into_values()
            .cloned()
            .map(|(parts, mut at)| {
                reindex(&mut at);
                (parts, at)
            })
            .collect();
        NameScope { context, selectors }
    }

    pub(in crate::registry::fields) fn target_names(
        &mut self,
        node: &SyntaxNode,
        steps: &[crate::scope::Step],
    ) {
        for step in steps {
            if let crate::scope::Step::EventTarget(name) = step {
                self.template(
                    node,
                    "event_target".into(),
                    NameRole::Read(Vec::new()),
                    name,
                );
            }
        }
    }

    pub(super) fn template(&mut self, node: &SyntaxNode, kind: String, role: NameRole, text: &str) {
        if !text.contains('$') {
            return;
        }
        let Some(mut pattern) = self.pattern(text) else {
            return;
        };
        let Some(when) = parameters::body_guard(node) else {
            return;
        };
        pattern.when = when;
        self.observations.push(Observation::Name(
            Box::new(NameTemplate {
                kind,
                role,
                pattern,
            }),
            node.text_range().into(),
        ));
    }

    pub(super) fn name_operand(
        &mut self,
        rules: &Rules,
        node: &SyntaxNode,
        forms: &[&Rule],
        scope: &Context,
    ) {
        self.name_field(
            rules,
            node,
            scalar_forms(rules, forms.iter().copied()),
            scope,
        );
    }

    pub(super) fn name_field<'a>(
        &mut self,
        rules: &Rules,
        node: &SyntaxNode,
        forms: impl Iterator<Item = &'a E>,
        scope: &Context,
    ) {
        if !node.text().contains_char('$') {
            return;
        }
        for (kind, role, spelling) in field_names(rules, &plain::text(node), forms, || {
            vec![self.name_scope(scope)]
        }) {
            self.template(node, kind, role, &spelling);
        }
    }

    pub(super) fn command_name(
        &mut self,
        rules: &Rules,
        category: &str,
        entry: &Entry,
        scope: &Context,
    ) {
        let Some(key) = entry.key() else { return };
        let name = plain::text(key.syntax());
        // A dynamic command can select a setter or reader by its spelling.
        // Do not retain unrelated scalar operands or caller-supplied script.
        let prefix = name.split('$').next().unwrap().to_ascii_lowercase();
        let suffix = name.rsplit('$').next().unwrap().to_ascii_lowercase();
        let accepts_name = || {
            rules.aliases.get(category).is_some_and(|aliases| {
                aliases.iter().any(|(key, forms)| {
                    let key = key.to_ascii_lowercase();
                    key.starts_with(&prefix)
                        && key.ends_with(&suffix)
                        && name_kind(rules, scalar_forms(rules, forms.iter())).is_some()
                })
            })
        };
        let operand = match entry.value() {
            Some(Value::Scalar(value)) if accepts_name() => {
                self.pattern(&plain::text(value.syntax()))
            }
            _ => None,
        };
        let kind = format!("scripted_{category}");
        // A computed scripted call can also forward name fragments. Only
        // propagate bindings selected by an actual callee's name templates.
        if entry.value().and_then(plain::block).is_some()
            && let Some(when) = parameters::body_guard(entry.syntax())
            && let Some(mut command) = self.pattern(&name)
        {
            command.when = when;
            self.forward(entry, &kind, command, scope, self.bindings(entry));
        }
        self.template(
            key.syntax(),
            kind,
            NameRole::Command {
                scope: vec![self.name_scope(scope)],
                operand,
            },
            &name,
        );
    }
}

// A dynamic flag can supply two independent names, its family and the
// saved target in its owner expression. Interpret the complete field before
// recording any one of its uses.
pub(super) fn field_names<'a>(
    rules: &Rules,
    text: &str,
    forms: impl Iterator<Item = &'a E>,
    scope: impl Fn() -> Vec<NameScope>,
) -> Vec<(String, NameRole, String)> {
    let mut uses = Vec::new();
    let mut expressions = Vec::new();
    let mut spelling = text.to_owned();
    let mut selector = None;
    for form in forms {
        match form {
            E::Template {
                prefix,
                reference,
                suffix,
            } => {
                if let Some(inner) = super::super::references::inner_id(text, prefix, suffix) {
                    spelling = inner.to_owned();
                    expressions.push(reference.as_ref());
                }
            }
            E::LocalisationTemplate(pattern) => {
                spelling = pattern.replace('$', text);
                expressions.push(&E::Localisation);
            }
            E::Scope(_) | E::ScopeGroup(_) | E::ScopeField => {
                selector = Some(text.to_owned());
                expressions.push(form);
            }
            _ => expressions.push(form),
        }
    }
    if let Some((kind, mut role)) = name_kind(rules, expressions.into_iter()) {
        if matches!(role, NameRole::Set(_) | NameRole::Read(_))
            && let Some((name, owner)) = spelling.split_once('@')
        {
            if kind.ends_with("_flag") {
                uses.push((kind.clone(), NameRole::FlagScope(scope()), owner.to_owned()));
            }
            spelling = name.to_owned();
        }
        if matches!(kind.as_str(), "event_target" | "global_event_target")
            && matches!(role, NameRole::Set(_))
        {
            role = NameRole::Save(scope());
        }
        uses.push((kind, role, spelling));
    }
    if let Some(selector) = selector
        && selector.contains(':')
        && let Some(steps) = crate::scope::parse(&rules.scopes, &selector)
    {
        for step in steps {
            if let crate::scope::Step::EventTarget(name) = step {
                uses.push(("event_target".into(), NameRole::Read(Vec::new()), name));
            }
        }
    }
    uses
}

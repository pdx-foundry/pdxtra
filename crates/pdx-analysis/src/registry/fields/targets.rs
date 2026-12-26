use super::{Checker, names::Occurrence, plain, resolve, values::deferred};
use crate::{ParameterType, SavedTarget, Severity, scope::ScopeType};
use pdx_rules::{Expression, Rule, RuleValue};
use pdxscript::script::syntax::{Entry, Kind, SyntaxNode};
use std::collections::BTreeMap;

pub(super) type Types = BTreeMap<String, ScopeType>;

pub(super) fn save_global(key: &str) -> Option<bool> {
    if key.eq_ignore_ascii_case("save_event_target_as") {
        Some(false)
    } else if key.eq_ignore_ascii_case("save_global_event_target_as") {
        Some(true)
    } else {
        None
    }
}

impl Checker<'_> {
    // Dynamic branches can discard speculative field checks. Keep their
    // concrete target reads, except where a rule identified literal data.
    pub(super) fn collect_targets(&mut self) {
        for node in self.item.syntax().descendants() {
            if !matches!(node.kind(), Kind::Key | Kind::Scalar)
                || node.parent().is_some_and(|p| p.kind() == Kind::Key)
                || self
                    .literal_values
                    .contains(&usize::from(node.text_range().start()))
            {
                continue;
            }
            if node.kind() == Kind::Key
                && let Some(global) = save_global(&plain::text(&node))
            {
                self.collect_save(&node, global);
            } else if node.text().contains_char(':') {
                self.read_node(&node);
            }
        }
    }

    pub(super) fn target_value(&mut self, node: &SyntaxNode, forms: &[&Rule]) {
        if !node.text().contains_char(':') {
            return;
        }
        let reads_scope = forms
            .iter()
            .any(|rule| match &resolve(self.rules, rule).value {
                RuleValue::Scalar(
                    Expression::Scope(_)
                    | Expression::ScopeGroup(_)
                    | Expression::ScopeField
                    | Expression::ValueField(_)
                    | Expression::IntValueField(_),
                ) => true,
                RuleValue::Scalar(Expression::Value(_) | Expression::ValueSet(_)) => {
                    node.text().contains_char('@')
                }
                _ => false,
            });
        if !reads_scope {
            self.literal_values.insert(node.text_range().start().into());
        }
    }

    pub(super) fn target_arguments(&mut self, kind: &str, id: &str, entry: &Entry) {
        super::scripts::scalar_arguments(entry, ':', |name, value| {
            // Before signatures are available, mark potential reads for a second pass.
            if self.targets.is_some() && !self.scope_argument(kind, id, &name, value) {
                self.literal_values
                    .insert(value.text_range().start().into());
            }
        });
    }

    fn scope_argument(&self, kind: &str, id: &str, name: &str, value: &SyntaxNode) -> bool {
        let mut found = false;
        for (i, (index, signatures)) in self.indexes.iter().zip(self.signatures).enumerate() {
            if !index.get(kind).is_some_and(|ids| ids.contains_key(id)) {
                continue;
            }
            let Some(parameter) = signatures
                .get(kind)
                .and_then(|s| s.get(id))
                .and_then(|s| s.parameters.get(name))
            else {
                return false;
            };
            if !reads_scope(&parameter.ty, value) {
                return false;
            }
            if i == 0 {
                return true;
            }
            found = true;
        }
        found
    }

    fn read_node(&mut self, node: &SyntaxNode) {
        let raw = node.to_string();
        let start = usize::from(node.text_range().start()) + usize::from(raw.starts_with('"'));
        self.collect_reads(raw.trim_matches('"'), start);
    }

    fn collect_save(&mut self, key: &SyntaxNode, global: bool) {
        let Some(value) = key.next_sibling().filter(|v| v.kind() == Kind::Scalar) else {
            return;
        };
        let raw = value.to_string();
        let name = raw.trim_matches('"').split('@').next().unwrap();
        if name.is_empty() || deferred(name) {
            return;
        }
        let offset = usize::from(key.text_range().start());
        let scope = self.save_scopes.remove(&offset).unwrap_or_default();
        self.saves
            .entry(name.into())
            .or_default()
            .push(SavedTarget { global, scope });
        let start = usize::from(value.text_range().start()) + usize::from(raw.starts_with('"'));
        self.target_name(name, start, true);
    }

    fn collect_reads(&mut self, text: &str, mut pos: usize) {
        for part in text.split(['.', '@', '|']) {
            let step = part.trim_end_matches('?');
            let mut prefix = step;
            while let Some((_, tail)) = prefix.split_once(':') {
                if let Some(name) = crate::scope::target_name(prefix) {
                    if !name.contains([':', ' ', '$']) {
                        self.target_name(name, pos + step.len() - name.len(), false);
                    }
                    break;
                }
                prefix = tail;
            }
            pos += part.len() + 1;
        }
    }

    fn target_name(&mut self, name: &str, start: usize, write: bool) {
        self.names.push(Occurrence {
            set: "event_target".into(),
            alternatives: vec![],
            name: name.into(),
            write,
            severity: Severity::Error,
            origin: self.item.origin_at(start..start + name.len()),
        });
    }
}

// Numeric parameters can read scoped variables. An unconstrained scope
// selector is inferred as a token and may carry an explicit @scope suffix.
fn reads_scope(ty: &ParameterType, value: &SyntaxNode) -> bool {
    match ty {
        ParameterType::Scope(_) => true,
        ParameterType::OneOf(options) => options.iter().any(|ty| reads_scope(ty, value)),
        ParameterType::Int | ParameterType::Float => value.text().contains_char('.'),
        ParameterType::Token | ParameterType::Name(_) => value.text().contains_char('@'),
        _ => false,
    }
}

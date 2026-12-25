use super::{Checker, plain, resolve, values};
use crate::{Argument, Code, Definitions};
use pdx_rules::{Expression, Rule, RuleValue, Rules};
use pdxscript::script::syntax::{Entry, Scalar, SyntaxNode, Value};
use std::collections::{BTreeMap, BTreeSet};

pub(crate) type Index = BTreeMap<String, BTreeMap<String, BTreeSet<String>>>;

pub(crate) fn index(rules: &Rules, definitions: &Definitions, complete: bool) -> Index {
    let mut index = Index::new();
    for (kind, ids) in &definitions.index {
        let names = index.entry(kind.clone()).or_default();
        for (id, items) in ids {
            names.insert(
                id.clone(),
                items
                    .iter()
                    .flat_map(|item| item.subtypes.iter().cloned())
                    .collect(),
            );
        }
    }
    if !complete {
        return index;
    }
    // Named swaps can also be referenced by their base kind.
    for kind in rules.kinds.values() {
        let Some(base) = kind.base_type.as_deref() else {
            continue;
        };
        let Some(ids) = definitions.index.get(base) else {
            continue;
        };
        for item in ids.values().flatten() {
            let Some(parent) = Entry::cast(item.syntax()) else {
                continue;
            };
            for entry in plain::definition_entries(kind, vec![parent]) {
                let Some(key) = entry.key() else { continue };
                let key = plain::text(key.syntax());
                if plain::matches_key(kind, &key)
                    && let Some(body) = entry.value().and_then(plain::block)
                    && let Some(id) = plain::id(kind, &key, body.entries())
                {
                    index
                        .get_mut(base)
                        .unwrap()
                        .entry(id)
                        .or_default()
                        .extend(item.subtypes.iter().cloned());
                }
            }
        }
    }
    index
}

pub(super) fn inner_id<'a>(text: &'a str, prefix: &str, suffix: &str) -> Option<&'a str> {
    text.strip_prefix(prefix)?.strip_suffix(suffix)
}

struct Missing {
    span: super::Span,
    arguments: Vec<Argument>,
}

impl Checker<'_> {
    pub(super) fn reference_key(&self, expr: &Expression) -> bool {
        match expr {
            Expression::Kind { name, .. } => self.checks_kind(name),
            Expression::Template { reference, .. } => self.reference_key(reference),
            _ => false,
        }
    }

    fn checks_kind(&self, name: &str) -> bool {
        if matches!(name, "modifier" | "scripted_trigger" | "scripted_effect") {
            return false;
        }
        self.rules.kinds.get(name).is_some_and(|kind| {
            !kind.paths.iter().any(|path| {
                matches!(
                    path.split('/').next(),
                    Some("interface" | "gfx" | "sound" | "music" | "fonts")
                )
            })
        })
    }

    pub(super) fn accepts_form(&self, rule: &Rule, value: &Value) -> bool {
        let form = &resolve(self.rules, rule).value;
        if self.complete
            && let RuleValue::Scalar(Expression::Template {
                prefix,
                reference,
                suffix,
            }) = form
            && let Expression::Kind { name, .. } = reference.as_ref()
            && self.checks_kind(name)
        {
            let Value::Scalar(scalar) = value else {
                return false;
            };
            let text = plain::text(scalar.syntax());
            return values::deferred(&text) || inner_id(&text, prefix, suffix).is_some();
        }
        values::accepts(self.rules, form, value)
    }

    pub(super) fn entry_references(&mut self, entry: &Entry, rule: &Rule) {
        if let Some(expr) = &rule.key
            && let Some(key) = entry.key()
            && let Some(error) = self.missing(expr, key.syntax())
        {
            self.report_missing(rule, error);
        }
        if let RuleValue::Scalar(expr) = &resolve(self.rules, rule).value
            && let Some(Value::Scalar(value)) = entry.value()
            && let Some(error) = self.missing(expr, value.syntax())
        {
            self.report_missing(rule, error);
        }
    }

    fn report_missing(&mut self, rule: &Rule, error: Missing) {
        self.report(
            error.span,
            Code::UnknownReference,
            self.severity(rule, false),
            error.arguments,
            vec![],
        );
    }

    pub(super) fn known(&self, name: &str, subtype: Option<&str>, id: &str) -> bool {
        self.indexes.iter().any(|index| {
            index
                .get(name)
                .and_then(|ids| ids.get(id))
                .is_some_and(|types| subtype.is_none_or(|s| types.contains(s)))
        })
    }

    pub(super) fn bare_reference(&mut self, rules: &[&Rule], node: &SyntaxNode) {
        let value = Value::Scalar(Scalar::cast(node.clone()).unwrap());
        let mut first = None;
        for rule in rules {
            let form = &resolve(self.rules, rule).value;
            if let RuleValue::Scalar(expr) = form
                && self.accepts_form(rule, &value)
            {
                let Some(error) = self.missing(expr, node) else {
                    return;
                };
                first.get_or_insert((*rule, error));
            }
        }
        if let Some((rule, error)) = first {
            self.report_missing(rule, error);
        }
    }

    fn missing(&mut self, expr: &Expression, node: &SyntaxNode) -> Option<Missing> {
        let expr = match expr {
            Expression::Alias { key, .. } => key.as_ref(),
            other => other,
        };
        if !matches!(expr, Expression::Kind { .. } | Expression::Template { .. }) {
            return None;
        }
        let raw = node.to_string();
        let text = raw.trim_matches('"');
        if values::deferred(text) {
            return None;
        }
        let mut start = usize::from(node.text_range().start()) + usize::from(raw.starts_with('"'));
        let (expr, id) = match expr {
            Expression::Template {
                prefix,
                reference,
                suffix,
            } => {
                let id = inner_id(text, prefix, suffix)?;
                start += prefix.len();
                (reference.as_ref(), id)
            }
            _ => (expr, text),
        };
        let Expression::Kind { name, subtype } = expr else {
            return None;
        };
        if !self.checks_kind(name) {
            return None;
        }
        self.lookup(name, subtype.as_deref(), id, start, None)
    }

    pub(super) fn scripted_call(&mut self, category: &str, id: &str, node: &SyntaxNode) {
        let name = if category == "trigger" {
            "scripted_trigger"
        } else {
            "scripted_effect"
        };
        let start =
            usize::from(node.text_range().start()) + usize::from(node.to_string().starts_with('"'));
        if let Some(error) = self.lookup(name, None, id, start, Some(category)) {
            self.report(
                error.span,
                Code::UnknownReference,
                crate::Severity::Error,
                error.arguments,
                vec![],
            );
        }
    }

    fn lookup(
        &mut self,
        name: &str,
        subtype: Option<&str>,
        id: &str,
        start: usize,
        category: Option<&str>,
    ) -> Option<Missing> {
        let expected = || {
            subtype
                .as_ref()
                .map_or_else(|| name.to_owned(), |s| format!("{name}.{s}"))
        };
        if self.known(name, subtype, id) {
            if let Some(sites) = &mut self.sites {
                sites.push(crate::ResolvedReference {
                    expected: expected(),
                    id: id.into(),
                    origin: self.item.origin_at(start..start + id.len()),
                });
            }
            return None;
        }
        let mut arguments = vec![Argument::Id(id.into()), Argument::ExpectedKind(expected())];
        if let Some(other) = self
            .indexes
            .iter()
            .flat_map(|index| index.iter())
            .filter(|(other, ids)| other.as_str() != name && ids.contains_key(id))
            .map(|(kind, _)| kind)
            .min_by_key(|kind| {
                (
                    category.is_some()
                        && !matches!(kind.as_str(), "scripted_trigger" | "scripted_effect"),
                    *kind,
                )
            })
        {
            arguments.push(Argument::ActualKind(other.clone()));
        }
        if let Some((_, suggestion)) = self
            .indexes
            .iter()
            .filter_map(|index| index.get(name))
            .flat_map(|ids| ids.keys())
            .filter(|candidate| {
                candidate.len().abs_diff(id.len()) <= 2 && self.known(name, subtype, candidate)
            })
            .chain(
                category
                    .and_then(|c| self.aliases.get(c))
                    .into_iter()
                    .flat_map(|aliases| aliases.literal.keys())
                    .filter(|candidate| candidate.len().abs_diff(id.len()) <= 2),
            )
            .map(|candidate| (strsim::levenshtein(id, candidate), candidate))
            .filter(|(distance, _)| *distance <= 2)
            .min()
        {
            arguments.push(Argument::SuggestedId(suggestion.clone()));
        }
        Some(Missing {
            span: start..start + id.len(),
            arguments,
        })
    }
}

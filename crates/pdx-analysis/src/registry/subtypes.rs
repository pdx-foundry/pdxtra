use super::{Item, plain};
use pdx_rules::{Expression, KeyFilter, Operator, RegistryKind, Rule, RuleValue, Rules};
use pdxscript::script::syntax::{Entry, Value};
use std::collections::{BTreeMap, BTreeSet};

/// Whether a definition has a subtype: kind, subtype, then ID.
type HasSubtype<'a> = &'a dyn Fn(&str, &str, &str) -> bool;

impl Item {
    /// Drop subtypes that require a subtype of another definition which that
    /// definition does not have. Classification sees one file and accepts any
    /// name. The project index uses that result, so this step cannot cycle.
    pub(super) fn refine(
        &self,
        rules: &Rules,
        kind: &RegistryKind,
        has_subtype: HasSubtype,
    ) -> Option<Self> {
        let candidates: Vec<_> = kind
            .subtypes
            .values()
            .filter(|sub| self.subtypes.contains(&sub.name))
            .filter(|sub| names_subtype(sub.selector.children()))
            .collect();
        if candidates.is_empty() {
            return None;
        }
        let node = self.syntax();
        let fields = match Entry::cast(node.clone()) {
            Some(entry) => fields(
                self.emission
                    .as_ref()
                    .and_then(|e| e.name_entry())
                    .into_iter()
                    .chain(
                        entry
                            .value()
                            .and_then(plain::block)
                            .iter()
                            .flat_map(|block| block.entries()),
                    ),
            ),
            None => fields(node.children().filter_map(Entry::cast)),
        };
        let mut item = self.clone();
        for sub in candidates {
            if !matches_fields(rules, &fields, sub.selector.children(), has_subtype) {
                item.subtypes.remove(&sub.name);
            }
        }
        Some(item)
    }

    /// Expand matching subtype blocks at this level, preserving source order.
    pub fn applicable_rules<'a>(&self, rules: &'a [Rule]) -> Vec<&'a Rule> {
        let mut result = Vec::new();
        for rule in rules {
            if let Some(Expression::Subtype(conditions)) = &rule.key {
                if conditions
                    .iter()
                    .all(|c| self.subtypes.contains(&c.name) != c.negated)
                {
                    result.extend(self.applicable_rules(rule.children()));
                }
            } else {
                result.push(rule);
            }
        }
        result
    }
}

fn names_subtype(selectors: &[Rule]) -> bool {
    selectors.iter().any(|rule| match &rule.value {
        RuleValue::Scalar(Expression::Kind { subtype, .. }) => subtype.is_some(),
        RuleValue::Block(children) => names_subtype(children),
        _ => false,
    })
}

pub(super) fn matches_key(filter: &KeyFilter, key: &str) -> bool {
    filter.keys.iter().any(|k| k == key) != (filter.operator == Operator::Exclude)
}

pub(super) fn classify(
    rules: &Rules,
    kind: &RegistryKind,
    key: &str,
    entries: impl Iterator<Item = Entry>,
) -> BTreeSet<String> {
    if kind.subtypes.is_empty() {
        return BTreeSet::new();
    }
    let fields = fields(entries);
    kind.subtypes
        .values()
        .filter(|sub| {
            sub.key_filter
                .as_ref()
                .is_none_or(|filter| matches_key(filter, key))
                && matches_fields(rules, &fields, sub.selector.children(), &|_, _, _| true)
        })
        .map(|sub| sub.name.clone())
        .collect()
}

type Fields = BTreeMap<String, Vec<Value>>;

fn fields(entries: impl Iterator<Item = Entry>) -> Fields {
    let mut fields = Fields::new();
    for entry in entries {
        if let (Some(key), Some(value)) = (entry.key(), entry.value()) {
            fields
                .entry(plain::text(key.syntax()))
                .or_default()
                .push(value);
        }
    }
    fields
}

// Different keys are required together. Rules for the same key are alternatives.
// A single matching occurrence suffices for a positive selector.
fn matches_fields(
    rules: &Rules,
    input: &Fields,
    selectors: &[Rule],
    has_subtype: HasSubtype,
) -> bool {
    selectors.iter().all(|selector| {
        let Some(key) = selector.literal_key() else {
            return false;
        };
        // A forbidden selector expresses absence (e.g. species traits have
        // no leader_class). Positive selectors still need only one match.
        if selector.cardinality.max == Some(0) {
            return !input
                .get(key)
                .into_iter()
                .flatten()
                .any(|value| matches_value(rules, &selector.value, value, has_subtype));
        }
        let Some(values) = input.get(key) else {
            return selector.cardinality.min == 0;
        };
        selectors
            .iter()
            .filter(|rule| rule.literal_key() == Some(key) && rule.cardinality.max != Some(0))
            .any(|rule| {
                values
                    .iter()
                    .any(|value| matches_value(rules, &rule.value, value, has_subtype))
            })
    })
}

fn matches_value(
    rules: &Rules,
    expected: &RuleValue,
    value: &Value,
    has_subtype: HasSubtype,
) -> bool {
    match (expected, value) {
        (RuleValue::Scalar(Expression::Any), _) => true,
        (RuleValue::Scalar(expr), Value::Scalar(s)) => {
            let text = plain::text(s.syntax());
            match expr {
                Expression::Literal(expected) => *expected == text,
                Expression::Bool => matches!(text.as_str(), "yes" | "no"),
                Expression::Int(range) => text.parse::<i64>().is_ok_and(|n| {
                    range.as_ref().is_none_or(|r| {
                        r.min
                            .is_none_or(|min| n > min || (!r.min_exclusive && n == min))
                            && r.max.is_none_or(|max| n <= max)
                    })
                }),
                Expression::Enum(name) => rules
                    .enums
                    .get(name)
                    .is_some_and(|values| values.contains(&text)),
                Expression::Kind {
                    name,
                    subtype: Some(subtype),
                } => has_subtype(name, subtype, &text),
                // Reference resolution is a separate check.
                Expression::Kind { .. } | Expression::Scalar => true,
                _ => false,
            }
        }
        (RuleValue::Block(children), _) => plain::block(value.clone()).is_some_and(|block| {
            children.is_empty()
                || matches_fields(rules, &fields(block.entries()), children, has_subtype)
        }),
        _ => false,
    }
}

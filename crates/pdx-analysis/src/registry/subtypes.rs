use super::{Item, plain};
use pdx_rules::{Expression, KeyFilter, Operator, RegistryKind, Rule, RuleValue, Rules};
use pdxscript::script::syntax::{Entry, Value};
use std::collections::{BTreeMap, BTreeSet};

impl Item {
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
                && matches_fields(rules, &fields, sub.selector.children())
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
fn matches_fields(rules: &Rules, input: &Fields, selectors: &[Rule]) -> bool {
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
                .any(|value| matches_value(rules, &selector.value, value));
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
                    .any(|value| matches_value(rules, &rule.value, value))
            })
    })
}

fn matches_value(rules: &Rules, expected: &RuleValue, value: &Value) -> bool {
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
                // Reference resolution is a separate check.
                Expression::Kind { .. } | Expression::Scalar => true,
                _ => false,
            }
        }
        (RuleValue::Block(children), _) => plain::block(value.clone()).is_some_and(|block| {
            children.is_empty() || matches_fields(rules, &fields(block.entries()), children)
        }),
        _ => false,
    }
}

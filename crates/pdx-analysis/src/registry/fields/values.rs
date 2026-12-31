use super::{Checker, plain, references::inner_id, resolve};
use crate::registry::variables::{Resolved, VariableForm};
use pdx_rules::{Expression as E, Range, Rule, RuleValue};
use pdxscript::script::syntax::{Kind, SyntaxNode, Value};

pub(in crate::registry) fn scalar(node: &SyntaxNode, variable: Option<&Resolved>) -> Resolved {
    if let Some(value) = variable {
        return value.clone();
    }
    let text = plain::text(node);
    if deferred(&text) {
        Resolved::Deferred
    } else {
        Resolved::Literal(text)
    }
}

impl Checker<'_> {
    pub(super) fn variable_at(&self, node: &SyntaxNode) -> Option<&Resolved> {
        let offset = self.item.offset + usize::from(node.text_range().start());
        self.variables.get(&offset)
    }

    pub(super) fn scalar(&self, node: &SyntaxNode) -> Resolved {
        scalar(node, self.variable_at(node))
    }

    pub(super) fn accepts_form(&self, rule: &Rule, value: &Value) -> bool {
        let form = &resolve(self.rules, rule).value;
        let text = match value {
            Value::Scalar(s) => match self.scalar(s.syntax()) {
                Resolved::Deferred => return true,
                Resolved::Invalid => return false,
                Resolved::Form(actual) => return accepts_form_only(self.rules, form, Some(actual)),
                Resolved::Number => return accepts_form_only(self.rules, form, None),
                Resolved::Literal(text) => Some(text),
            },
            _ => None,
        };
        let RuleValue::Scalar(expr) = form else {
            return text.is_none();
        };
        match expr {
            expr if super::references::sprite_patterns(expr).is_some() => true,
            E::Template {
                prefix,
                reference,
                suffix,
            } if self.reference_key(reference) => {
                text.is_some_and(|s| inner_id(&s, prefix, suffix).is_some())
            }
            E::Colour(kind) => self.colour(value, Some(kind)),
            E::ColourField => self.colour(value, None),
            E::Literal(word) => text.is_some_and(|s| s.eq_ignore_ascii_case(word)),
            E::Bool => {
                text.is_some_and(|s| s.eq_ignore_ascii_case("yes") || s.eq_ignore_ascii_case("no"))
            }
            E::Int(range) => text
                .and_then(|s| s.parse::<i64>().ok())
                .is_some_and(|n| in_range(n, range)),
            E::Float(range) => text
                .and_then(|s| s.parse::<f64>().ok())
                .is_some_and(|n| n.is_finite() && in_range(n, range)),
            E::PercentageField => text
                .as_deref()
                .and_then(|s| s.strip_suffix('%'))
                .is_some_and(|s| s.parse::<f64>().is_ok_and(f64::is_finite)),
            E::Enum(name) => text.is_some_and(|s| {
                self.rules.complex_enums.contains_key(name)
                    || self.rules.enums.get(name).is_none_or(|members| {
                        members.iter().any(|member| member.eq_ignore_ascii_case(&s))
                    })
            }),
            E::Scope(_) | E::ScopeGroup(_) | E::ScopeField => {
                text.is_some_and(|s| crate::scope::parse(&self.rules.scopes, &s).is_some())
            }
            E::Scalar
            | E::Kind { .. }
            | E::Localisation
            | E::LocalisationTemplate(_)
            | E::LocalisationSynced
            | E::LocalisationInline
            | E::Filepath(_)
            | E::Filename(_)
            | E::Icon(_)
            | E::Value(_)
            | E::ValueSet(_)
            | E::ValueField(_)
            | E::IntValueField(_)
            | E::ComplexEnum(_) => text.is_some(),
            _ => true,
        }
    }

    pub(super) fn scope_value(&mut self, rule: &Rule, node: &SyntaxNode, isolated: bool) {
        use crate::scope;
        let RuleValue::Scalar(expr) = &resolve(self.rules, rule).value else {
            return;
        };
        let tables = &self.rules.scopes;
        let (label, expected): (&str, &[String]) = match expr {
            E::Scope(name) => (name, std::slice::from_ref(name)),
            E::ScopeGroup(name) => (name, tables.groups.get(name).map_or(&[], Vec::as_slice)),
            E::ScopeField => ("", &[]),
            _ => return,
        };
        let Resolved::Literal(text) = self.scalar(node) else {
            return;
        };
        let Some(steps) = scope::parse(tables, &text) else {
            return;
        };
        if self.highlights.is_some() && self.variable_at(node).is_none() {
            self.highlight_scope(node);
        }
        let (result, errors) = self.scope.evaluate_links(
            tables,
            &steps,
            super::targets::lookup(self.targets, self.item, node.text_range().into(), &steps),
            |_, _| {},
        );
        let severity = self.severity(rule, false);
        let span: super::Span = node.text_range().into();
        if !errors.is_empty() {
            let start = span.start + usize::from(node.to_string().starts_with('"'));
            for (name, link, found, range) in errors {
                let at = if self.variable_at(node).is_some() {
                    span.clone()
                } else {
                    start + range.start..start + range.end
                };
                self.mismatch(at, name, &link.input_scopes, found, severity);
            }
        } else if let Some(mut found) = result.rejected(tables, expected) {
            if let scope::ScopeType::Types(types) = &mut found.ty {
                *types = types.iter().map(|ty| tables.display_name(ty)).collect();
            }
            self.mismatch(span, &text, &[label.into()], found, severity);
        } else if isolated
            && !expected.is_empty()
            && let Some(sites) = &mut self.scopes
        {
            sites.push(super::ScopeSite {
                category: "value".into(),
                name: text,
                operand: super::ScopeOperand::Value {
                    expected: expected.to_vec(),
                    result: result.ty,
                },
                this: self.scope.this.ty.clone(),
                origin: self.item.origin_at(span),
            });
        }
    }

    fn colour(&self, value: &Value, expected: Option<&str>) -> bool {
        let Value::HeadedBlock(headed) = value else {
            return false;
        };
        let (Some(header), Some(block)) = (headed.header(), headed.block()) else {
            return false;
        };
        let kind = plain::text(header.syntax());
        if !matches!(kind.as_str(), "rgb" | "hsv") || expected.is_some_and(|name| name != kind) {
            return false;
        }
        let mut count = 0;
        for item in block.items() {
            if item.kind() != Kind::Scalar {
                return false;
            }
            count += 1;
            let channel = match self.scalar(&item) {
                Resolved::Deferred | Resolved::Number | Resolved::Form(VariableForm::Int) => {
                    continue;
                }
                Resolved::Form(VariableForm::Float) if kind == "hsv" => continue,
                Resolved::Form(_) | Resolved::Invalid => return false,
                Resolved::Literal(text) => text,
            };
            // Vanilla uses brightness above 1 for luminous planets.
            let valid = match kind.as_str() {
                "rgb" => channel.parse::<u8>().is_ok(),
                "hsv" => channel
                    .parse::<f64>()
                    .is_ok_and(|n| n.is_finite() && n >= 0.0 && (count == 3 || n <= 1.0)),
                _ => false,
            };
            if !valid {
                return false;
            }
        }
        (3..=4).contains(&count)
    }
}

// A library fact can disprove a form, but cannot establish a range or an exact spelling.
// None denotes a numeric result that could be either integral or fractional.
fn accepts_form_only(
    rules: &pdx_rules::Rules,
    expected: &RuleValue,
    actual: Option<VariableForm>,
) -> bool {
    use VariableForm::*;
    let RuleValue::Scalar(expr) = expected else {
        return false;
    };
    let possible = |form| actual.map_or(form != Other, |known| known == form);
    match expr {
        E::Colour(_) | E::ColourField => false,
        E::Int(_) => possible(Int),
        E::Float(_) => possible(Int) || possible(Float),
        E::Bool | E::PercentageField => possible(Other),
        E::Literal(text) => possible(VariableForm::of(text)),
        E::Enum(name) => {
            rules.complex_enums.contains_key(name)
                || rules.enums.get(name).is_none_or(|members| {
                    members
                        .iter()
                        .any(|member| possible(VariableForm::of(member)))
                })
        }
        _ => true,
    }
}

pub(super) fn deferred(text: &str) -> bool {
    text.starts_with('@')
        || text
            .split_once('$')
            .is_some_and(|(_, tail)| tail.contains('$'))
}

fn in_range<T: PartialOrd + Copy>(n: T, range: &Option<Range<T>>) -> bool {
    range.as_ref().is_none_or(|r| {
        r.min
            .is_none_or(|min| n > min || (!r.min_exclusive && n == min))
            && r.max.is_none_or(|max| n <= max)
    })
}

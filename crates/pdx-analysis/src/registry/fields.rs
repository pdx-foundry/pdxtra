mod values;
use super::{Definitions, Item, plain};
use crate::{Argument, Code, Diagnostic, Location, Severity};
use pdx_rules::{Expression, Rule, RuleOption, RuleValue, Rules};
use pdxscript::script::syntax::{Entry, Kind, SyntaxNode};

pub(crate) fn check(definitions: &Definitions, rules: &Rules, out: &mut Vec<Diagnostic>) {
    for (kind, ids) in &definitions.index {
        let Some(bodies) = rules.bodies.get(kind) else {
            continue;
        };
        for item in ids.values().flatten() {
            let node = item.syntax();
            let mut checker = Checker {
                item,
                out,
                rules,
                definitions,
                default: rules.kinds[kind]
                    .severity
                    .as_deref()
                    .and_then(level)
                    .unwrap_or(Severity::Error),
            };
            for body in bodies {
                if let RuleValue::Block(children) = &body.value {
                    if let Some(entry) = Entry::cast(node.clone()) {
                        checker.entry(&entry, children);
                    } else {
                        checker.block(&node, children, 0..0);
                    }
                }
            }
        }
    }
}

fn level(name: &str) -> Option<Severity> {
    match name {
        "info" => Some(Severity::Info),
        "warning" => Some(Severity::Warning),
        "error" => Some(Severity::Error),
        _ => None,
    }
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum KeyMatch {
    Shape,
    Known,
}

struct Field<'a> {
    rule: &'a Rule,
    alternatives: Vec<&'a Rule>,
    possible: usize,
    count: usize,
    first: Span,
}

fn fields(rules: Vec<&Rule>) -> Vec<Field<'_>> {
    // Scalar and block alternatives for a key share an occurrence count.
    let mut fields: Vec<Field<'_>> = Vec::new();
    for rule in rules {
        if rule.key.is_none() {
            continue;
        }
        if let Some(field) = fields.iter_mut().find(|f| f.rule.key == rule.key) {
            field.alternatives.push(rule);
        } else {
            fields.push(Field {
                rule,
                alternatives: vec![rule],
                possible: 0,
                count: 0,
                first: 0..0,
            });
        }
    }
    fields
}

struct Checker<'a> {
    item: &'a Item,
    rules: &'a Rules,
    definitions: &'a Definitions,
    default: Severity,
    out: &'a mut Vec<Diagnostic>,
}

type Span = std::ops::Range<usize>;

impl Checker<'_> {
    fn severity(&self, rule: &Rule, soft: bool) -> Severity {
        rule.options
            .iter()
            .find_map(|opt| match opt {
                RuleOption::Severity(name) => level(name),
                _ => None,
            })
            .unwrap_or(if soft && self.default == Severity::Error {
                Severity::Warning
            } else {
                self.default
            })
    }

    // Membership breaks ties only. Unknown references still match by shape.
    fn computed(&self, expr: &Expression, key: &str) -> Option<KeyMatch> {
        use KeyMatch::{Known, Shape};
        if key.is_empty() {
            return None;
        }
        match expr {
            Expression::Int(_) => key.parse::<i64>().is_ok().then_some(Known),
            Expression::Float(_) => key
                .parse::<f64>()
                .is_ok_and(f64::is_finite)
                .then_some(Known),
            Expression::Bool => matches!(key, "yes" | "no").then_some(Known),
            Expression::Template {
                prefix,
                reference,
                suffix,
            } => self.computed(reference, key.strip_prefix(prefix)?.strip_suffix(suffix)?),
            Expression::Enum(name) => Some(
                if self
                    .rules
                    .enums
                    .get(name)
                    .is_some_and(|values| values.iter().any(|v| v == key))
                {
                    Known
                } else {
                    Shape
                },
            ),
            Expression::Kind { name, subtype } => {
                let known = self
                    .definitions
                    .index
                    .get(name)
                    .and_then(|ids| ids.get(key))
                    .is_some_and(|items| {
                        items
                            .iter()
                            .any(|item| subtype.as_ref().is_none_or(|s| item.subtypes.contains(s)))
                    });
                Some(if known { Known } else { Shape })
            }
            Expression::Scalar
            | Expression::Localisation
            | Expression::Value(_)
            | Expression::ValueSet(_)
            | Expression::Any => Some(Shape),
            _ => None,
        }
    }

    fn candidates(&self, fields: &[Field], name: &str) -> Vec<usize> {
        let mut best = None;
        let mut indices = Vec::new();
        for (i, field) in fields.iter().enumerate() {
            let Some(rank) = self.computed(field.rule.key.as_ref().unwrap(), name) else {
                continue;
            };
            if Some(rank) > best {
                indices.clear();
                best = Some(rank);
            }
            if Some(rank) == best {
                indices.push(i);
            }
        }
        indices
    }

    // Try each alternative in isolation. Prefer a valid block, then the
    // fewest errors and warnings, with declaration order breaking ties.
    fn check_forms(&mut self, field: &Field, entry: &Entry, span: Span, name: &str) {
        let mut forms = field.alternatives.clone();
        if let Some(op) = entry.operator()
            && matches!(op.syntax().text(), ">" | "<" | ">=" | "<=" | "!=")
        {
            forms.retain(|rule| rule.operator == Some(pdx_rules::Operator::Equal));
            if forms.is_empty() {
                self.out.push(Diagnostic {
                    code: Code::InvalidOperator,
                    severity: self.severity(field.rule, false),
                    location: self.location(op.syntax().text_range().into()),
                    arguments: vec![Argument::ExpectedForm("=".into())],
                    related: vec![],
                });
                return;
            }
        }
        if let Some(value) = entry.value() {
            let matching: Vec<_> = forms
                .iter()
                .copied()
                .filter(|rule| values::accepts(self.rules, &rule.value, &value))
                .collect();
            if matching.is_empty() {
                let mut arguments = Vec::new();
                for rule in &forms {
                    let form = Argument::ExpectedForm(rule.value_form.clone());
                    if !arguments.contains(&form) {
                        arguments.push(form);
                    }
                }
                self.out.push(Diagnostic {
                    code: Code::InvalidValue,
                    severity: self.severity(forms[0], false),
                    location: self.location(value.syntax().text_range().into()),
                    arguments,
                    related: vec![],
                });
                forms.truncate(1);
            } else {
                forms = matching;
            }
        }
        let start = self.out.len();
        let mut best = None;
        for rule in &forms {
            if rule.cardinality.max.is_some_and(|max| field.count > max) {
                self.out.push(Diagnostic {
                    code: Code::DuplicateField,
                    severity: self.severity(rule, rule.cardinality.soft_max),
                    location: self.location(span.clone()),
                    arguments: vec![Argument::FieldName(name.into())],
                    related: (field.count > 1)
                        .then(|| self.location(field.first.clone()))
                        .into_iter()
                        .collect(),
                });
            }
            if matches!(rule.value, RuleValue::Block(_)) {
                self.entry(entry, rule.children());
            }
            if forms.len() == 1 || self.out.len() == start {
                return;
            }
            let diagnostics = self.out.split_off(start);
            let score = (
                diagnostics
                    .iter()
                    .filter(|d| d.severity == Severity::Error)
                    .count(),
                diagnostics.len(),
            );
            if best.as_ref().is_none_or(|(previous, _)| score < *previous) {
                best = Some((score, diagnostics));
            }
        }
        if let Some((_, diagnostics)) = best {
            self.out.extend(diagnostics);
        }
    }

    fn location(&self, span: Span) -> Location {
        let source = &self.item.origin.source;
        Location {
            path: source.path.clone(),
            range: source.range.start + span.start..source.range.start + span.end,
        }
    }

    fn entry(&mut self, entry: &Entry, children: &[Rule]) {
        if let Some(block) = entry.value().and_then(plain::block)
            && let Some(key) = entry.key()
        {
            self.block(block.syntax(), children, key.syntax().text_range().into());
        }
    }

    fn block(&mut self, node: &SyntaxNode, children: &[Rule], owner: Span) {
        let mut rules = self.item.applicable_rules(children);
        if rules
            .iter()
            .any(|r| matches!(r.key, Some(Expression::AliasName(_))))
        {
            return;
        }
        // For an empty definition, report unconditional requirements
        // first. A supplied field may change which subtype applies.
        if self.item.subtypes.is_empty()
            && node.parent().is_some_and(|p| p.parent().is_none())
            && !node.children().any(|c| c.kind() == Kind::Entry)
            && children
                .iter()
                .any(|r| r.literal_key().is_some() && r.cardinality.min > 0)
        {
            rules = children
                .iter()
                .filter(|r| !matches!(r.key, Some(Expression::Subtype(_))))
                .collect();
        }
        let mut fields = fields(rules);
        let mut dynamic = false;
        for child in node.children() {
            if matches!(child.kind(), Kind::Region | Kind::RawRegion) {
                dynamic = true;
                continue;
            }
            let Some(entry) = Entry::cast(child) else {
                continue;
            };
            let Some(key) = entry.key() else { continue };
            let name = plain::text(key.syntax());
            if name == "inline_script" {
                dynamic = true;
                continue;
            }
            if name.starts_with('@') {
                continue;
            }
            let span: Span = key.syntax().text_range().into();
            let index = if let Some(i) = fields
                .iter()
                .position(|f| f.rule.literal_key() == Some(&name))
            {
                Some(i)
            } else {
                match self.candidates(&fields, &name).as_slice() {
                    [] => None,
                    [i] => Some(*i),
                    ambiguous => {
                        // Each candidate could satisfy its minimum, but none
                        // has a definite occurrence towards its maximum.
                        for &i in ambiguous {
                            fields[i].possible += 1;
                        }
                        continue;
                    }
                }
            };
            let Some(i) = index else {
                self.out.push(Diagnostic {
                    code: Code::UnknownField,
                    severity: self.default,
                    location: self.location(span),
                    arguments: vec![Argument::FieldName(name)],
                    related: vec![],
                });
                continue;
            };
            let field = &mut fields[i];
            if field.count == 0 {
                field.first = span.clone();
            }
            field.count += 1;
            self.check_forms(field, &entry, span, &name);
        }
        if !dynamic {
            for Field {
                rule,
                count,
                possible,
                ..
            } in fields
            {
                if count + possible < rule.cardinality.min {
                    self.out.push(Diagnostic {
                        code: Code::MissingField,
                        severity: self.severity(rule, rule.cardinality.soft_min),
                        location: self.location(owner.clone()),
                        arguments: vec![Argument::FieldName(rule.spelling.clone().unwrap())],
                        related: vec![],
                    });
                }
            }
        }
    }
}

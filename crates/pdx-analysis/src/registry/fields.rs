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
            let mut checker = Checker { item, out };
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

fn shape(expr: &Expression, key: &str) -> bool {
    match expr {
        Expression::Int(_) => key.parse::<i64>().is_ok(),
        Expression::Template {
            prefix,
            reference,
            suffix,
        } => key
            .strip_prefix(prefix)
            .and_then(|s| s.strip_suffix(suffix))
            .is_some_and(|s| shape(reference, s)),
        Expression::Kind { .. }
        | Expression::Enum(_)
        | Expression::Scalar
        | Expression::Localisation
        | Expression::Value(_)
        | Expression::ValueSet(_)
        | Expression::Any => !key.is_empty(),
        _ => false,
    }
}

fn severity(rule: &Rule, soft: bool) -> Severity {
    rule.options
        .iter()
        .find_map(|opt| match opt {
            RuleOption::Severity(level) => match level.as_str() {
                "info" => Some(Severity::Info),
                "warning" => Some(Severity::Warning),
                "error" => Some(Severity::Error),
                _ => None,
            },
            _ => None,
        })
        .unwrap_or(if soft {
            Severity::Warning
        } else {
            Severity::Error
        })
}

struct Field<'a> {
    rule: &'a Rule,
    block: Option<&'a Rule>,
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
        let block = matches!(rule.value, RuleValue::Block(_)).then_some(rule);
        if let Some(field) = fields.iter_mut().find(|f| f.rule.key == rule.key) {
            field.block = field.block.or(block);
        } else {
            fields.push(Field {
                rule,
                block,
                count: 0,
                first: 0..0,
            });
        }
    }
    fields
}

struct Checker<'a> {
    item: &'a Item,
    out: &'a mut Vec<Diagnostic>,
}

type Span = std::ops::Range<usize>;

impl Checker<'_> {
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
            let index = fields
                .iter()
                .position(|f| f.rule.literal_key() == Some(&name))
                .or_else(|| {
                    fields
                        .iter()
                        .position(|f| f.rule.key.as_ref().is_some_and(|expr| shape(expr, &name)))
                });
            let Some(i) = index else {
                self.out.push(Diagnostic {
                    code: Code::UnknownField,
                    severity: Severity::Error,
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
            let nested = field
                .block
                .filter(|_| entry.value().and_then(plain::block).is_some());
            let rule = nested.unwrap_or(field.rule);
            if rule.cardinality.max.is_some_and(|max| field.count > max) {
                self.out.push(Diagnostic {
                    code: Code::DuplicateField,
                    severity: severity(rule, rule.cardinality.soft_max),
                    location: self.location(span),
                    arguments: vec![Argument::FieldName(name)],
                    related: (field.count > 1)
                        .then(|| self.location(field.first.clone()))
                        .into_iter()
                        .collect(),
                });
            }
            if let Some(nested) = nested {
                self.entry(&entry, nested.children());
            }
        }
        if !dynamic {
            for Field { rule, count, .. } in fields {
                if count < rule.cardinality.min {
                    self.out.push(Diagnostic {
                        code: Code::MissingField,
                        severity: severity(rule, rule.cardinality.soft_min),
                        location: self.location(owner.clone()),
                        arguments: vec![Argument::FieldName(rule.spelling.clone().unwrap())],
                        related: vec![],
                    });
                }
            }
        }
    }
}

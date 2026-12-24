use crate::{Diagnostics, Expression, Rule, RuleValue, model, resolve};
use pdxscript::cwt::Diagnostic;
use std::collections::BTreeMap;

/// Check local files against shared declarations. Core supplies names, but its
/// own references and plugin-only sections are outside the lint target.
pub fn lint(files: &[(&'static str, String)], core: &[(&'static str, String)]) -> Diagnostics {
    fn read(files: &[(&'static str, String)]) -> (Vec<Rule>, Diagnostics) {
        let sources = files
            .iter()
            .map(|(name, source)| (*name, source.as_str()))
            .collect::<Vec<_>>();
        model::read(&sources)
    }
    let (core, mut diagnostics) = read(core);
    let (mut nodes, local) = read(files);
    diagnostics.extend(local);
    // Compare before resolution removes invalid references or merges declarations.
    if !core.is_empty() {
        duplicates(&nodes, &core, &mut diagnostics);
    }
    resolve::resolve(&mut nodes, &core, &mut diagnostics);
    diagnostics.sort_by(|(a, x), (b, y)| (a, x.span.start).cmp(&(b, y.span.start)));
    diagnostics
}

// Ordinary aliases and enum lists are additive. Only compare single aliases,
// type declarations and the bodies of types declared in core.
fn duplicates(nodes: &[Rule], core: &[Rule], diagnostics: &mut Diagnostics) {
    let mut aliases = BTreeMap::new();
    let mut types = BTreeMap::new();
    let mut bodies = BTreeMap::new();
    for rule in core {
        match &rule.key {
            Some(Expression::SingleAlias(name)) => {
                aliases.entry(name).or_insert(rule);
            }
            _ if rule.literal_key() == Some("types") => {
                for entry in rule.children() {
                    if let Some(Expression::Type(name)) = &entry.key {
                        types.insert(name.as_str(), entry);
                    }
                }
            }
            Some(Expression::Literal(name)) => {
                bodies.insert(name.as_str(), rule);
            }
            _ => {}
        }
    }
    let mut report = |local: &Rule, shared: &Rule, name: String| {
        let detail = if same_rule(local, shared) {
            "identical definition"
        } else {
            "definition differs"
        };
        diagnostics.push((
            local.file.into(),
            Diagnostic {
                kind: "duplicate-declaration".into(),
                span: local.span,
                message: format!(
                    "{name} already defined at {}:{} ({detail})",
                    shared.file, shared.line
                ),
            },
        ));
    };
    for rule in nodes {
        match &rule.key {
            Some(Expression::SingleAlias(name)) => {
                if let Some(shared) = aliases.get(name) {
                    report(rule, shared, format!("single_alias[{name}]"));
                }
            }
            _ if rule.literal_key() == Some("types") => {
                for entry in rule.children() {
                    if let Some(Expression::Type(name)) = &entry.key
                        && let Some(shared) = types.get(name.as_str())
                    {
                        report(entry, shared, format!("type[{name}]"));
                    }
                }
            }
            Some(Expression::Literal(name)) if types.contains_key(name.as_str()) => {
                if let Some(shared) = bodies.get(name.as_str()) {
                    report(rule, shared, format!("body of type[{name}]"));
                }
            }
            _ => {}
        }
    }
}

fn same_rule(a: &Rule, b: &Rule) -> bool {
    a.valid
        && b.valid
        && a.key == b.key
        && a.operator == b.operator
        && a.options == b.options
        && match (&a.value, &b.value) {
            (RuleValue::Scalar(x), RuleValue::Scalar(y)) => x == y,
            (RuleValue::Block(x), RuleValue::Block(y)) => {
                x.len() == y.len() && x.iter().zip(y).all(|(x, y)| same_rule(x, y))
            }
            _ => false,
        }
}

use crate::{Expression, Rule, RuleOption, RuleValue};
use pdxscript::cwt::Diagnostic;
use std::collections::{BTreeMap, BTreeSet};

pub(super) fn table(name: &str) -> bool {
    matches!(
        name,
        "scopes"
            | "scope_groups"
            | "links"
            | "modifiers"
            | "modifier_categories"
            | "on_actions"
            | "game_rules"
            | "overrides"
            | "localisation_links"
            | "localisation_commands"
            | "localisation_promotions"
            | "database_object_types"
            | "defines"
    )
}

#[derive(Default, PartialEq)]
struct Names {
    kinds: BTreeMap<String, BTreeSet<String>>,
    enums: BTreeSet<String>,
    aliases: BTreeSet<String>,
    singles: BTreeSet<String>,
    scopes: BTreeSet<String>,
    groups: BTreeSet<String>,
    has_modifiers: bool,
    unions: BTreeSet<String>,
    shared: BTreeSet<String>,
}

impl Names {
    fn collect(nodes: &[Rule], core: &[Rule]) -> Self {
        let mut names = Self::default();
        for node in nodes.iter().chain(core).filter(|r| r.valid) {
            // An inject path selects a named body with file.cwt@body/*.
            for option in &node.options {
                if let RuleOption::Inject(path) = option
                    && let Some((_, body)) = path.split_once('@')
                    && let Some(name) = body.strip_suffix("/*")
                {
                    names.shared.insert(name.to_owned());
                }
            }
            names.has_modifiers |=
                node.literal_key() == Some("modifiers") && !node.children().is_empty();
            match &node.key {
                Some(Expression::Alias { category, .. }) => {
                    names.aliases.insert(category.clone());
                }
                Some(Expression::SingleAlias(name)) => {
                    names.singles.insert(name.clone());
                }
                _ => {}
            }
            for entry in node.children().iter().filter(|r| r.valid) {
                match (node.literal_key(), &entry.key) {
                    (Some("types"), Some(Expression::Type(name))) => {
                        let subtypes = names.kinds.entry(name.clone()).or_default();
                        for child in entry.children().iter().filter(|r| r.valid) {
                            if let Some(Expression::Subtype(c)) = &child.key {
                                subtypes.insert(c[0].name.clone());
                            }
                        }
                    }
                    (
                        Some("enums"),
                        Some(Expression::Enum(name) | Expression::ComplexEnum(name)),
                    ) => {
                        names.enums.insert(name.clone());
                    }
                    (Some("unions"), Some(Expression::Union(name))) => {
                        names.unions.insert(name.clone());
                    }
                    (Some("scope_groups"), Some(Expression::Literal(name))) => {
                        names.groups.insert(name.clone());
                    }
                    (Some("scopes"), Some(Expression::Literal(name))) => {
                        names.scopes.insert(name.to_lowercase());
                        for aliases in entry
                            .children()
                            .iter()
                            .filter(|r| r.literal_key() == Some("aliases"))
                        {
                            names.scopes.extend(
                                aliases
                                    .children()
                                    .iter()
                                    .filter_map(Rule::literal_value)
                                    .map(str::to_owned),
                            );
                        }
                    }
                    _ => {}
                }
            }
        }
        names
    }

    fn known(&self, node: &Rule) -> bool {
        match &node.key {
            Some(Expression::Alias { .. } | Expression::SingleAlias(_)) => true,
            Some(Expression::Macro(name)) => name == "inline_script",
            Some(Expression::Literal(name)) => {
                self.kinds.contains_key(name)
                    || table(name)
                    || self.shared.contains(name)
                    || matches!(
                        name.as_str(),
                        "types" | "enums" | "rows" | "unions" | "values"
                    )
            }
            _ => false,
        }
    }

    fn check(&self, expr: &Expression, body: Option<&str>, errors: &mut Vec<String>) {
        use Expression::*;
        match expr {
            Alias { key, .. } | ValuePair { target: key, .. } | Template { reference: key, .. } => {
                self.check(key, body, errors)
            }
            Enum(n) if !self.enums.contains(n) => errors.push(format!("enum[{n}]")),
            Union(n) if !self.unions.contains(n) => errors.push(format!("union[{n}]")),
            SingleAliasRight(n) if !self.singles.contains(n) => {
                errors.push(format!("single_alias_right[{n}]"))
            }
            AliasName(n) if !self.aliases.contains(n) => errors.push(format!("alias_name[{n}]")),
            Scope(n) if n != "any" && !self.scopes.contains(n) => {
                errors.push(format!("scope[{n}]"))
            }
            ScopeGroup(n) if !self.groups.contains(n) => errors.push(format!("scope_group[{n}]")),
            Kind { name, subtype } => match subtype {
                Some(s)
                    if !self
                        .kinds
                        .get(name)
                        .is_some_and(|set| s.split('.').all(|part| set.contains(part))) =>
                {
                    errors.push(format!("<{name}.{s}>"))
                }
                // Modifier names come from the modifiers table.
                None if name == "modifier" && self.has_modifiers => {}
                None if !self.kinds.contains_key(name) => errors.push(format!("<{name}>")),
                _ => {}
            },
            Subtype(conditions) => {
                if let Some(set) = body.and_then(|b| self.kinds.get(b)) {
                    for c in conditions {
                        if !set.contains(&c.name) {
                            errors.push(format!("subtype[{}]", c.name));
                        }
                    }
                }
            }
            _ => {}
        }
    }

    fn retain(
        &self,
        node: &mut Rule,
        body: Option<&str>,
        diagnostics: &mut Vec<(String, Diagnostic)>,
    ) -> bool {
        if !node.valid {
            return false;
        }
        let mut errors = Vec::new();
        if let Some(key) = &node.key {
            self.check(key, body, &mut errors);
        }
        match &mut node.value {
            RuleValue::Scalar(value) => self.check(value, body, &mut errors),
            RuleValue::Block(children) => {
                children.retain_mut(|child| self.retain(child, body, diagnostics))
            }
        }
        let valid = errors.is_empty();
        for message in errors {
            diagnostics.push((
                node.file.to_string(),
                Diagnostic {
                    kind: "unresolved-reference".into(),
                    message,
                    span: node.span,
                },
            ));
        }
        valid
    }
}

pub(super) fn resolve(
    nodes: &mut Vec<Rule>,
    core: &[Rule],
    diagnostics: &mut Vec<(String, Diagnostic)>,
) {
    let mut names = Names::collect(nodes, core);
    loop {
        nodes.retain_mut(|node| {
            if !node.valid {
                return false;
            }
            if !names.known(node) {
                if node.key.is_none()
                    && let Some((file, last)) = diagnostics.last_mut()
                    && file == node.file.as_ref()
                    && last.kind == "unknown-section"
                    && last.span.line == node.line
                {
                    last.message.push(' ');
                    last.message
                        .push_str(node.spelling.as_deref().unwrap_or_default());
                    last.span.end = node.span.end;
                    return false;
                }
                diagnostics.push((
                    node.file.to_string(),
                    Diagnostic {
                        kind: "unknown-section".into(),
                        message: node.spelling.clone().unwrap_or_default(),
                        span: node.span,
                    },
                ));
                return false;
            }
            let body = node.literal_key().map(str::to_owned);
            names.retain(node, body.as_deref(), diagnostics)
        });
        // A rejected declaration may have been the last definition of a name.
        let next = Names::collect(nodes, core);
        if next == names {
            break;
        }
        names = next;
    }
}

use crate::Rule;
use std::collections::{BTreeMap, BTreeSet};

/// A scope slot in a rule or script signature. Chain depths start at one.
#[cfg_attr(
    feature = "vanilla-cache",
    derive(serde::Serialize, serde::Deserialize)
)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum ScopeSlot {
    /// The current scope at the call.
    This,
    /// The root of the caller's context.
    Root,
    /// A scope in the caller's FROM chain.
    From(usize),
    /// A previous scope on the caller's stack.
    Prev(usize),
}

impl ScopeSlot {
    /// Parse a lowercase scope slot name such as `this` or `fromfrom`.
    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "" => None,
            "this" => Some(Self::This),
            "root" => Some(Self::Root),
            s if s.trim_start_matches("from").is_empty() => Some(Self::From(s.len() / 4)),
            s if s.trim_start_matches("prev").is_empty() => Some(Self::Prev(s.len() / 4)),
            _ => None,
        }
    }
}

/// A project-local correction to the scope entering a rule body.
#[derive(Debug)]
pub struct ScopeOverride {
    /// Slots to replace with canonical type names.
    pub slots: Vec<(ScopeSlot, String)>,
    /// Location of the correction in pdx.toml.
    pub source: crate::RuleSource,
}

#[derive(Debug, Clone)]
pub struct Scope {
    pub name: String,
    pub aliases: Vec<String>,
    pub is_subscope_of: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct Link {
    pub source: crate::RuleSource,
    pub input_scopes: Vec<String>,
    pub output_scope: Option<String>,
    pub prefix: Option<String>,
    pub data_source: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct ScopeTables {
    // The bundle declares Design twice. Keep declarations in source order.
    pub scopes: Vec<Scope>,
    pub groups: BTreeMap<String, Vec<String>>,
    pub links: BTreeMap<String, Link>,
    names: BTreeMap<String, usize>,
    prefixes: BTreeMap<String, String>,
}

fn words(rule: &Rule) -> Vec<String> {
    rule.literal_value()
        .into_iter()
        .chain(rule.children().iter().filter_map(Rule::literal_value))
        .map(str::to_owned)
        .collect()
}

impl ScopeTables {
    pub(crate) fn read(tables: &BTreeMap<String, Vec<Rule>>) -> Self {
        let mut result = Self::default();
        for section in ["scopes", "scope_groups", "links"] {
            for entry in tables.get(section).into_iter().flatten() {
                let Some(name) = entry.literal_key() else {
                    continue;
                };
                let fields = |key| {
                    entry
                        .children()
                        .iter()
                        .filter(move |field| field.literal_key() == Some(key))
                };
                let list = |key| fields(key).flat_map(words).collect();
                let scalar = |key| fields(key).next().map(|field| field.value_form.clone());
                match section {
                    "scopes" => {
                        let scope = Scope {
                            name: name.into(),
                            aliases: list("aliases"),
                            is_subscope_of: list("is_subscope_of"),
                        };
                        for spelling in std::iter::once(&scope.name).chain(&scope.aliases) {
                            result
                                .names
                                .insert(spelling.to_ascii_lowercase(), result.scopes.len());
                        }
                        result.scopes.push(scope);
                    }
                    "scope_groups" => {
                        result.groups.insert(name.into(), words(entry));
                    }
                    _ => {
                        let link = Link {
                            source: entry.into(),
                            input_scopes: list("input_scopes"),
                            output_scope: scalar("output_scope"),
                            prefix: scalar("prefix"),
                            data_source: scalar("data_source"),
                        };
                        let name = name.to_ascii_lowercase();
                        if let Some(prefix) = &link.prefix
                            && !prefix.is_empty()
                        {
                            result
                                .prefixes
                                .insert(prefix.to_ascii_lowercase(), name.clone());
                        }
                        result.links.insert(name, link);
                    }
                }
            }
        }
        result
    }

    pub fn prefixed_link(&self, part: &str) -> Option<&str> {
        self.prefixes.iter().find_map(|(prefix, name)| {
            part.strip_prefix(prefix)
                .filter(|id| !id.is_empty())
                .map(|_| name.as_str())
        })
    }

    /// Use the declared scope name for diagnostics, even when a link
    /// returns an alias such as galactic_object for System.
    pub fn display_name(&self, name: &str) -> String {
        self.names.get(&name.to_ascii_lowercase()).map_or_else(
            || name.to_owned(),
            |&i| self.scopes[i].name.to_ascii_lowercase(),
        )
    }

    pub fn accepts(&self, required: &str, actual: &str) -> bool {
        if matches!(required, "all" | "any") || required.eq_ignore_ascii_case(actual) {
            return true;
        }
        let Some(required) = self.names.get(&required.to_ascii_lowercase()) else {
            return false;
        };
        let mut pending = vec![actual];
        let mut seen = BTreeSet::new();
        while let Some(name) = pending.pop() {
            if let Some(index) = self.names.get(&name.to_ascii_lowercase())
                && seen.insert(index)
            {
                if index == required {
                    return true;
                }
                pending.extend(
                    self.scopes[*index]
                        .is_subscope_of
                        .iter()
                        .map(String::as_str),
                );
            }
        }
        false
    }
}

#[cfg(all(test, feature = "bundled"))]
#[test]
fn bundled_scope_declarations() {
    let rules = crate::bundled();
    let tables = &rules.scopes;
    assert_eq!(tables.scopes.len(), rules.tables["scopes"].len());
    assert_eq!(tables.groups.len(), rules.tables["scope_groups"].len());
    assert_eq!(tables.links.len(), rules.tables["links"].len());
    assert_eq!(
        tables.links["pop_faction_parameter"].data_source.as_deref(),
        Some("enum[pop_faction_parameter]")
    );
    assert!(tables.groups["carrier"].iter().any(|s| s == "colony"));
    assert!(tables.accepts("system", "galactic_object"));
    assert!(tables.accepts("carrier", "planet"));
    assert!(tables.accepts("carrier", "ship"));
    assert!(!tables.accepts("carrier", "colony"));
}

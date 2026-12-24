//! Typed Stellaris rules and registry metadata from DragonKnightOfBreeze/cwtools-stellaris-config.

mod expression;
mod options;
mod reader;
pub use expression::{Condition, Expression, Range};
pub use options::{Bounds, RuleOption};
pub use reader::{Operator, Rule, RuleValue};

use pdxscript::cwt;
use std::{collections::BTreeMap, sync::LazyLock};

pub const REVISION: &str = env!("RULE_REVISION");
const FILES: &[(&str, &str)] = include!(concat!(env!("OUT_DIR"), "/files.rs"));

#[derive(Debug)]
pub struct RegistryKind {
    pub name: String,
    /// Game-relative directories in declaration order.
    pub paths: Vec<String>,
    pub path_extension: Option<String>,
    pub name_field: Option<String>,
}

/// Ordered rules and the registry derived from them. A nonempty diagnostic
/// list means the revision is incomplete and cannot be used for validation.
/// Registry lookups remain available for output planning.
#[derive(Debug, Default)]
pub struct Rules {
    pub nodes: Vec<Rule>,
    pub kinds: BTreeMap<String, RegistryKind>,
    pub diagnostics: Vec<(String, cwt::Diagnostic)>,
}

/// Loads the embedded revision once per process.
pub fn bundled() -> &'static Rules {
    static RULES: LazyLock<Rules> = LazyLock::new(|| {
        let mut rules = Rules::default();
        for &(file, source) in FILES {
            let document = reader::parse(source, file);
            let mut reader = reader::Reader {
                file,
                source,
                diagnostics: document.diagnostics,
            };
            for raw in document.nodes {
                let node = reader.read(raw);
                if node.literal_key() == Some("types") {
                    for kind in node.children().iter().filter_map(registry_kind) {
                        rules.kinds.insert(kind.name.clone(), kind);
                    }
                }
                rules.nodes.push(node);
            }
            rules
                .diagnostics
                .extend(reader.diagnostics.into_iter().map(|d| (file.to_owned(), d)));
        }
        rules
    });
    &RULES
}

impl Rule {
    fn literal_key(&self) -> Option<&str> {
        match &self.key {
            Some(Expression::Literal(text)) => Some(text),
            _ => None,
        }
    }

    /// Returns nested rules in source order, including bare values.
    pub fn children(&self) -> &[Rule] {
        match &self.value {
            RuleValue::Block(nodes) => nodes,
            RuleValue::Scalar(_) => &[],
        }
    }
}

fn registry_kind(node: &Rule) -> Option<RegistryKind> {
    let Expression::Type(name) = node.key.as_ref()? else {
        return None;
    };
    let mut kind = RegistryKind {
        name: name.to_owned(),
        paths: Vec::new(),
        path_extension: None,
        name_field: None,
    };
    for field in node.children() {
        let RuleValue::Scalar(Expression::Literal(value)) = &field.value else {
            continue;
        };
        let text = value.as_str();
        match field.literal_key() {
            Some("path") => kind
                .paths
                .push(text.strip_prefix("game/").unwrap_or(text).to_owned()),
            Some("path_extension") => kind.path_extension = Some(text.to_owned()),
            Some("name_field") => kind.name_field = Some(text.to_owned()),
            _ => {}
        }
    }
    Some(kind)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loads_every_bundled_declaration() {
        let count = FILES
            .iter()
            .flat_map(|(_, source)| source.lines())
            .filter(|line| line.trim_start().starts_with("type["))
            .count();
        assert_eq!(count, 265);
        assert_eq!(bundled().kinds.len(), count);
    }

    #[test]
    fn diagnostics_match_pinned_rules() {
        let mut actual = String::new();
        for (file, d) in &bundled().diagnostics {
            use std::fmt::Write;
            writeln!(actual, "{}:{} {} {}", file, d.span.line, d.kind, d.message).unwrap();
        }
        assert_eq!(
            actual,
            include_str!("diagnostics.txt").replace("\r\n", "\n")
        );
    }

    #[test]
    fn counts_nested_rules_and_options() {
        let lines = FILES
            .iter()
            .flat_map(|(_, s)| s.lines())
            .map(str::trim_start);
        let aliases = lines.clone().filter(|l| l.starts_with("alias["));
        // Two aliases have nested enum keys with a second pair of brackets.
        assert_eq!(
            aliases
                .clone()
                .filter(|l| l.split_once(']').unwrap().1.trim_start().starts_with('='))
                .count(),
            2633
        );
        let expected = (
            aliases.count(),
            lines.clone().filter(|l| l.starts_with("type[")).count(),
            lines
                .filter(|l| {
                    l.strip_prefix("##")
                        .is_some_and(|s| s.trim_start().starts_with("cardinality "))
                })
                .count(),
        );
        assert_eq!(expected, (2635, 265, 7205));
        let (mut aliases, mut types, mut cardinalities) = (0, 0, 0);
        let mut pending: Vec<_> = bundled().nodes.iter().collect();
        while let Some(node) = pending.pop() {
            match node.key {
                Some(Expression::Alias { .. }) => aliases += 1,
                Some(Expression::Type(_)) => types += 1,
                _ => {}
            }
            cardinalities += node
                .options
                .iter()
                .filter(|o| matches!(o, RuleOption::Cardinality(_)))
                .count();
            if let RuleValue::Block(children) = &node.value {
                pending.extend(children);
            }
        }
        assert_eq!((aliases, types, cardinalities), expected);
    }

    #[test]
    fn looks_up_output_metadata() {
        let kinds = &bundled().kinds;
        let technology = &kinds["technology"];
        assert_eq!(technology.paths, ["common/technology"]);
        assert_eq!(technology.path_extension.as_deref(), Some(".txt"));
        assert_eq!(technology.name_field, None);
        let event = &kinds["event"];
        assert_eq!(event.paths, ["events"]);
        assert_eq!(event.name_field.as_deref(), Some("id"));
        assert!(!kinds.contains_key("unknown"));
        assert!(kinds["mod_descriptor"].paths.is_empty());
    }

    #[test]
    fn registry_field_can_be_a_keyword() {
        let source = "type[example] = { name_field = int }";
        let file = "example.cwt";
        let doc = reader::parse(source, file);
        let mut reader = reader::Reader {
            source,
            file,
            diagnostics: doc.diagnostics,
        };
        let node = reader.read(doc.nodes.into_iter().next().unwrap());
        assert_eq!(
            registry_kind(&node).unwrap().name_field.as_deref(),
            Some("int")
        );
    }

    #[test]
    fn preserves_path_order_and_explicit_empty_name_field() {
        let source = r#"type[example] = {
            path = "game/common/first"
            path = "second"
            name_field = ""
            subtype[other] = { path = ignored }
        }"#;
        let file = "example.cwt";
        let doc = reader::parse(source, file);
        let mut reader = reader::Reader {
            file,
            source,
            diagnostics: doc.diagnostics,
        };
        let node = reader.read(doc.nodes.into_iter().next().unwrap());
        let kind = registry_kind(&node).unwrap();
        assert_eq!(kind.paths, ["common/first", "second"]);
        assert_eq!(kind.name_field.as_deref(), Some(""));
    }
}

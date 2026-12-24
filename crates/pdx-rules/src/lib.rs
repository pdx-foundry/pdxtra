//! Stellaris registry types from DragonKnightOfBreeze/cwtools-stellaris-config.

use pdxscript::cwt::{self, Node, Value};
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

#[derive(Debug, Default)]
pub struct Rules {
    pub kinds: BTreeMap<String, RegistryKind>,
    pub diagnostics: Vec<(String, cwt::Diagnostic)>,
}

pub fn bundled() -> &'static Rules {
    static RULES: LazyLock<Rules> = LazyLock::new(|| {
        let mut rules = Rules::default();
        for &(file, source) in FILES {
            let document = cwt::parse(source, file);
            rules.diagnostics.extend(
                document
                    .diagnostics
                    .into_iter()
                    .map(|d| (file.to_owned(), d)),
            );
            for node in &document.nodes {
                if key(node) == Some("types") {
                    for kind in children(node).iter().filter_map(registry_kind) {
                        rules.kinds.insert(kind.name.clone(), kind);
                    }
                }
            }
        }
        rules
    });
    &RULES
}

fn key(node: &Node) -> Option<&str> {
    node.key.as_ref().map(|key| key.text.as_str())
}

fn children(node: &Node) -> &[Node] {
    match &node.value {
        Value::Block { nodes, .. } => nodes,
        Value::Scalar(_) => &[],
    }
}

fn registry_kind(node: &Node) -> Option<RegistryKind> {
    let name = key(node)?.strip_prefix("type[")?.strip_suffix(']')?;
    let mut kind = RegistryKind {
        name: name.to_owned(),
        paths: Vec::new(),
        path_extension: None,
        name_field: None,
    };
    for field in children(node) {
        let Value::Scalar(value) = &field.value else {
            continue;
        };
        let text = value.text.as_str();
        match key(field) {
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
        assert!(bundled().diagnostics.is_empty());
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
    fn preserves_path_order_and_explicit_empty_name_field() {
        let doc = cwt::parse(
            r#"type[example] = {
            path = "game/common/first"
            path = "second"
            name_field = ""
            subtype[other] = { path = ignored }
        }"#,
            "example.cwt",
        );
        let kind = registry_kind(&doc.nodes[0]).unwrap();
        assert_eq!(kind.paths, ["common/first", "second"]);
        assert_eq!(kind.name_field.as_deref(), Some(""));
    }
}

use super::plain;
use pdx_rules::{RegistryKind, Rule, Rules};
use pdxscript::script::syntax::{Entry, Kind, Root, SyntaxNode, Value};
use std::collections::{BTreeMap, BTreeSet};

pub type Members = BTreeMap<String, BTreeSet<String>>;

pub(super) struct Pattern<'a> {
    pub(super) name: &'a str,
    files: RegistryKind,
    from_root: bool,
    pattern: &'a [Rule],
}

pub(super) fn patterns(rules: &Rules) -> Vec<Pattern<'_>> {
    rules
        .complex_enums
        .iter()
        .filter_map(|(name, rule)| {
            let mut files = RegistryKind::default();
            let mut from_root = false;
            let mut pattern = None;
            for field in rule.children() {
                match field.literal_key() {
                    Some("path") => {
                        let path = field.literal_value()?.trim_start_matches("game/");
                        if matches!(
                            path.split('/').next(),
                            Some("interface" | "gfx" | "sound" | "music" | "fonts")
                        ) {
                            return None;
                        }
                        files.paths.push(path.into());
                    }
                    Some("path_extension") => {
                        files.path_extension = Some(field.literal_value()?.into())
                    }
                    Some("name") => pattern = Some(field.children()),
                    Some("start_from_root") => from_root = field.literal_value() == Some("yes"),
                    _ => {}
                }
            }
            Some(Pattern {
                name,
                files,
                from_root,
                pattern: pattern?,
            })
        })
        .collect()
}

impl Pattern<'_> {
    pub(super) fn collect(
        &self,
        path: &std::path::Path,
        root: Root,
        map: Option<&super::inline::SourceMap>,
        definitions: &mut super::Definitions,
    ) {
        if !self.files.matches_path(path) {
            return;
        }
        let names = definitions
            .enum_members
            .entry(self.name.into())
            .or_default();
        let declarations = definitions
            .enum_declarations
            .entry(self.name.into())
            .or_default();
        let mut add = |node: &SyntaxNode| {
            let raw = node.to_string();
            let name = raw.trim_matches('"');
            names.insert(name.into());
            let start = usize::from(node.text_range().start()) + usize::from(raw.starts_with('"'));
            let range = start..start + name.len();
            declarations.insert(match map {
                Some(map) => map.origin(range).source,
                None => crate::Location {
                    path: path.into(),
                    range,
                },
            });
        };
        if self.from_root {
            capture(root.syntax(), self.pattern, &mut add);
        } else {
            for block in root
                .entries()
                .filter_map(|entry| entry.value().and_then(plain::block))
            {
                capture(block.syntax(), self.pattern, &mut add);
            }
        }
    }
}

fn capture(node: &SyntaxNode, pattern: &[Rule], add: &mut impl FnMut(&SyntaxNode)) {
    for rule in pattern {
        let Some(key) = rule.literal_key() else {
            if rule.key.is_none() && rule.literal_value() == Some("enum_name") {
                for child in node.children().filter(|n| n.kind() == Kind::Scalar) {
                    add(&child);
                }
            }
            continue;
        };
        for entry in node.children().filter_map(Entry::cast) {
            let Some(field) = entry.key() else { continue };
            let text = plain::text(field.syntax());
            if key == "enum_name" {
                if entry.value().and_then(plain::block).is_some() {
                    add(field.syntax());
                }
            } else if text.eq_ignore_ascii_case(key) {
                match entry.value() {
                    Some(Value::Scalar(s)) if rule.literal_value() == Some("enum_name") => {
                        add(s.syntax());
                    }
                    Some(value) if !rule.children().is_empty() => {
                        if let Some(block) = plain::block(value) {
                            capture(block.syntax(), rule.children(), add);
                        }
                    }
                    _ => {}
                }
            }
        }
    }
}

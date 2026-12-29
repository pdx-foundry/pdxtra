use super::{Definitions, Item, plain};
use pdx_rules::{RegistryKind, Rule, Rules};
use pdxscript::script::syntax::{Entry, Kind, Root, SyntaxNode, Value};
use std::{
    collections::{BTreeMap, BTreeSet},
    ops::Range,
};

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
                        if crate::is_asset_path(std::path::Path::new(path)) {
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
        definitions: &mut Definitions,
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
        let mut add = |(name, range)| {
            names.insert(name);
            declarations.insert(match map {
                Some(map) => map.origin(range).source,
                None => crate::Location {
                    path: path.into(),
                    range,
                },
            });
        };
        self.capture_file(root.syntax(), &mut add);
    }

    fn capture_file(&self, root: &SyntaxNode, add: &mut impl FnMut((String, Range<usize>))) {
        if self.from_root {
            capture(root, self.pattern, add);
        } else {
            for block in root
                .children()
                .filter_map(Entry::cast)
                .filter_map(|entry| entry.value().and_then(plain::block))
            {
                capture(block.syntax(), self.pattern, add);
            }
        }
    }

    pub(super) fn collect_output(&self, definitions: &mut Definitions) {
        for (path, items) in &definitions.output {
            if !self.files.matches_path(path) {
                continue;
            }
            let names = definitions
                .enum_members
                .entry(self.name.into())
                .or_default();
            let declarations = definitions
                .enum_declarations
                .entry(self.name.into())
                .or_default();
            for item in items {
                self.capture_item(item, &mut |(name, range)| {
                    names.insert(name);
                    declarations.insert(item.origin_at(range).source);
                });
            }
        }
    }

    fn capture_item(&self, item: &Item, add: &mut impl FnMut((String, Range<usize>))) {
        let Some(entry) = Entry::cast(item.syntax()) else {
            return;
        };
        let Some(body) = entry.value().and_then(plain::block) else {
            return;
        };
        let Some(plan) = &item.emission else { return };
        if plan.body_only {
            self.capture_file(body.syntax(), add);
            return;
        }

        // Follow the generated path to the body. Ordinary patterns start
        // one level below the file root. Keep source offsets for captures.
        let Some(key) = entry.key() else { return };
        let spelling = plain::text(key.syntax());
        let native = plan.key.as_deref().unwrap_or(&spelling);
        let levels = plan.roots.iter().map(String::as_str).chain([native]);
        let mut pattern = self.pattern;
        for level in levels.skip(usize::from(!self.from_root)) {
            if pattern
                .iter()
                .any(|rule| rule.literal_key() == Some("enum_name"))
            {
                add((level.to_owned(), member(key.syntax()).1));
            }
            let Some(rule) = pattern.iter().find(|rule| {
                rule.literal_key()
                    .is_some_and(|name| name.eq_ignore_ascii_case(level))
            }) else {
                return;
            };
            pattern = rule.children();
        }
        if let Some(field) = plan
            .name_entry()
            .and_then(|e| e.key())
            .map(|k| plain::text(k.syntax()))
            && pattern.iter().any(|rule| {
                rule.literal_value() == Some("enum_name")
                    && rule
                        .literal_key()
                        .is_some_and(|name| name.eq_ignore_ascii_case(&field))
            })
        {
            add(member(key.syntax()));
        }
        capture(body.syntax(), pattern, add);
    }
}

fn member(node: &SyntaxNode) -> (String, Range<usize>) {
    let raw = node.to_string();
    let name = raw.trim_matches('"');
    let start = usize::from(node.text_range().start()) + usize::from(raw.starts_with('"'));
    (name.into(), start..start + name.len())
}

fn capture(node: &SyntaxNode, pattern: &[Rule], add: &mut impl FnMut((String, Range<usize>))) {
    for rule in pattern {
        let Some(key) = rule.literal_key() else {
            if rule.key.is_none() && rule.literal_value() == Some("enum_name") {
                for child in node.children().filter(|n| n.kind() == Kind::Scalar) {
                    add(member(&child));
                }
            }
            continue;
        };
        for entry in node.children().filter_map(Entry::cast) {
            let Some(field) = entry.key() else { continue };
            let text = plain::text(field.syntax());
            if key == "enum_name" {
                if entry.value().and_then(plain::block).is_some() {
                    add(member(field.syntax()));
                }
            } else if text.eq_ignore_ascii_case(key) {
                match entry.value() {
                    Some(Value::Scalar(s)) if rule.literal_value() == Some("enum_name") => {
                        add(member(s.syntax()));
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

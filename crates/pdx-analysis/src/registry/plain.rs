use super::{Definitions, Path, RegistryKind, Rules, subtypes};
use pdx_rules::Rule;
use pdxscript::script::syntax::{Block, Entry, Root, SyntaxNode, Value};

pub(super) fn block(value: Value) -> Option<Block> {
    match value {
        Value::Block(block) => Some(block),
        Value::HeadedBlock(headed) => headed.block(),
        Value::Scalar(_) => None,
    }
}

fn matches_path(kind: &RegistryKind, path: &Path) -> bool {
    let Some(dir) = path.parent() else {
        return false;
    };
    kind.base_type.is_none()
        && kind
            .path_file
            .as_ref()
            .is_none_or(|file| path.file_name().is_some_and(|f| f == file.as_str()))
        && kind.path_extension.as_ref().is_none_or(|ext| {
            path.extension()
                .is_some_and(|e| e.eq_ignore_ascii_case(ext.trim_start_matches('.')))
        })
        && (if kind.paths.is_empty() {
            kind.path_file.is_some() || kind.path_extension.is_some()
        } else {
            kind.paths.iter().any(|p| {
                if kind.path_strict {
                    dir == Path::new(p)
                } else {
                    dir.starts_with(p)
                }
            })
        })
}

fn matches_key(kind: &RegistryKind, key: &str) -> bool {
    !key.starts_with('@')
        && key != "inline_script"
        && kind
            .starts_with
            .as_ref()
            .is_none_or(|prefix| key.starts_with(prefix))
        && kind
            .key_filter
            .as_ref()
            .is_none_or(|filter| subtypes::matches_key(filter, key))
}

pub(super) fn text(node: &SyntaxNode) -> String {
    node.text().to_string().trim_matches('"').to_owned()
}

pub(super) fn id(
    kind: &RegistryKind,
    key: &str,
    mut fields: impl Iterator<Item = Entry>,
) -> Option<String> {
    let Some(field) = &kind.name_field else {
        return Some(key.to_owned());
    };
    if field.is_empty() {
        return Some(String::new());
    }
    let value = fields
        .find(|e| e.key().is_some_and(|k| text(k.syntax()) == *field))?
        .value()?;
    match value {
        Value::Scalar(s) => Some(text(s.syntax())),
        _ => None,
    }
}

pub(super) fn collect(result: &mut Definitions, rules: &Rules, path: &Path, root: Root) {
    let mut matched = false;
    for kind in rules.kinds.values().filter(|kind| matches_path(kind, path)) {
        matched = true;
        if kind.type_per_file {
            let Some(stem) = path.file_stem() else {
                continue;
            };
            let key = stem.to_string_lossy();
            if let Some(id) = id(kind, &key, root.entries()) {
                let item = result.item(
                    path,
                    root.syntax(),
                    subtypes::classify(rules, kind, &key, root.entries()),
                );
                result.insert(kind, id, item);
            }
            continue;
        }
        let mut entries: Vec<_> = root.entries().collect();
        for skip in &kind.skip_root_key {
            let levels = if skip.children().is_empty() {
                std::slice::from_ref(skip)
            } else {
                skip.children()
            };
            for level in levels.iter().filter_map(Rule::literal_value) {
                let mut nested = Vec::new();
                for entry in entries {
                    if (level == "any" || entry.key().is_some_and(|k| text(k.syntax()) == level))
                        && let Some(block) = entry.value().and_then(block)
                    {
                        nested.extend(block.entries());
                    }
                }
                entries = nested;
            }
        }
        for entry in entries {
            let Some(key) = entry.key().map(|k| text(k.syntax())) else {
                continue;
            };
            if matches_key(kind, &key)
                && let Some(block) = entry.value().and_then(block)
                && let Some(id) = id(kind, &key, block.entries())
            {
                let item = result.item(
                    path,
                    entry.syntax(),
                    subtypes::classify(rules, kind, &key, block.entries()),
                );
                result.insert(kind, id, item);
            }
        }
    }
    result.matched_files += usize::from(matched);
}

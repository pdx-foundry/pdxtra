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

pub(super) fn matches_key(kind: &RegistryKind, key: &str) -> bool {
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
        .find(|e| {
            e.key()
                .is_some_and(|k| text(k.syntax()).eq_ignore_ascii_case(field))
        })?
        .value()?;
    match value {
        Value::Scalar(s) => Some(text(s.syntax())),
        _ => None,
    }
}

pub(super) fn definition_entries(kind: &RegistryKind, mut entries: Vec<Entry>) -> Vec<Entry> {
    for skip in &kind.skip_root_key {
        let levels = if skip.children().is_empty() {
            std::slice::from_ref(skip)
        } else {
            skip.children()
        };
        for level in levels.iter().filter_map(Rule::literal_value) {
            let mut nested = Vec::new();
            for entry in entries {
                if (level == "any"
                    || entry.key().is_some_and(|k| {
                        let key = text(k.syntax());
                        // Mesh containers use both objectTypes and ObjectTypes.
                        key == level
                            || (kind.name == "model_mesh" && key.eq_ignore_ascii_case(level))
                    }))
                    && let Some(block) = entry.value().and_then(block)
                {
                    nested.extend(block.entries());
                }
            }
            entries = nested;
        }
    }
    entries
}

pub(super) fn collect(
    result: &mut Definitions,
    rules: &Rules,
    path: &Path,
    root: Root,
    map: Option<&super::Arc<super::inline::SourceMap>>,
) {
    let mut matched = super::variables::is_global_file(path);
    // The game GUI uses sprites from the bundled online interface too.
    let online = path.strip_prefix("pdx_online_assets").ok();
    for kind in rules.kinds.values().filter(|kind| {
        kind.matches_path(path)
            || (kind.name == "sprite" && online.is_some_and(|p| kind.matches_path(p)))
    }) {
        matched = true;
        if kind.type_per_file {
            let Some(stem) = path.file_stem() else {
                continue;
            };
            let key = stem.to_string_lossy();
            if let Some(id) = id(kind, &key, root.entries()) {
                let item = result.item(
                    map,
                    path,
                    root.syntax(),
                    subtypes::classify(rules, kind, &key, root.entries()),
                );
                result.insert(kind, id, item);
            }
            continue;
        }
        for entry in definition_entries(kind, root.entries().collect()) {
            let Some(key) = entry.key().map(|k| text(k.syntax())) else {
                continue;
            };
            if matches_key(kind, &key)
                && let Some(block) = entry.value().and_then(block)
                && let Some(id) = id(kind, &key, block.entries())
            {
                let item = result.item(
                    map,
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

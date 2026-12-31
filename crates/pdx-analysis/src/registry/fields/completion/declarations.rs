//! Augmented declarations are outside the field checker. Use the parser to
//! distinguish their headers from names and selectors inside script bodies.
use super::{Completion, Cursor, Kind, Rules, Span, SyntaxNode, plain, registry};
use pdxscript::script::{Mode, parse_syntax};

/// Shape to insert when completing a new declaration on its own line.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CompletionForm {
    #[default]
    Word,
    Function,
    Assignment,
    Target,
    Block,
    Registry {
        body: bool,
    },
}

pub(super) fn complete(
    rules: &Rules,
    source: &str,
    mut range: Span,
    offset: usize,
    tree: &SyntaxNode,
    marker: &str,
) -> Option<Vec<Completion>> {
    let token = tree
        .token_at_offset((range.start as u32).into())
        .right_biased()?;
    let parent = token.parent()?;
    let mut cursor = Cursor::default();
    match parent.kind() {
        Kind::Type => {
            for ty in [
                "int",
                "float",
                "bool",
                "token",
                "string",
                "text",
                "localization_key",
                "scope",
                "trigger",
                "effect",
            ] {
                cursor.offer(ty, "parameter type");
            }
            for ty in rules
                .kinds
                .keys()
                .chain(rules.enums.keys())
                .chain(rules.complex_enums.keys())
                .chain(&rules.value_set_names)
            {
                cursor.offer(ty, "parameter type");
            }
            return Some(cursor.finish(range));
        }
        Kind::ScopeUnion | Kind::ScopeCast => {
            for scope in &rules.scopes.scopes {
                cursor.offer(&scope.name.to_ascii_lowercase(), "scope type");
            }
            return Some(cursor.finish(range));
        }
        Kind::RegistryMarker | Kind::Scalar | Kind::Error => (),
        _ => return None,
    }
    if offset == range.end && source[range.clone()].ends_with(':') {
        range.start = offset;
    }
    let before = &source[..range.start];
    let after = &source[range.end..];
    let bare = after.lines().next().is_none_or(|line| {
        let rest = line.trim_start();
        rest.is_empty() || rest.starts_with('#')
    }) && !after.trim_start().starts_with(['=', '{']);

    if before.trim_end().ends_with(':') {
        registry_kinds(&mut cursor, rules, before, marker)?;
        let mut items = cursor.finish(range);
        for item in &mut items {
            item.form = CompletionForm::Registry { body: bare };
        }
        return Some(items);
    }

    // Do not replace an authored ID with a keyword, or suggest declarations
    // in a field value, a selector or a nested block.
    let container = parent.parent()?;
    match container.kind() {
        Kind::Root if parent.kind() == Kind::Scalar => (),
        Kind::Key if container.parent()?.parent()?.kind() == Kind::Root => (),
        _ => return None,
    }
    if source[range.clone()].contains(':') || after.starts_with(':') {
        return None;
    }
    Some(keywords(rules, range, bare))
}

// Without an operator the parser sees two scalars. Supply an empty body only
// in the probe, then ask the same planner used for emission.
fn registry_kinds(cursor: &mut Cursor, rules: &Rules, before: &str, marker: &str) -> Option<()> {
    let probe = format!("{before} {marker} = {{}}");
    let parsed = parse_syntax(&probe, Mode::Augmented);
    let entry = parsed.root().entries().find(|entry| {
        entry
            .marker()
            .and_then(|m| m.name())
            .is_some_and(|n| n.text() == marker)
    })?;
    let key = plain::text(entry.key()?.syntax());
    let block = entry.value().and_then(plain::block)?;
    for kind in rules.kinds.values() {
        let mut offer = |marker: &str| {
            if registry::output::plan(kind, &key, Some(marker), Some(&block)).is_ok() {
                cursor.offer(marker, "registry kind");
            }
        };
        offer(&kind.name);
        for subtype in kind.subtypes.keys() {
            offer(&format!("{}.{subtype}", kind.name));
        }
    }
    Some(())
}

fn keywords(rules: &Rules, range: Span, bare: bool) -> Vec<Completion> {
    let mut cursor = Cursor::default();
    for word in [
        "scripted_trigger",
        "scripted_effect",
        "module",
        "output_name",
        "namespace",
        "event_target",
    ] {
        cursor.offer(word, "declaration");
    }
    for flag in &rules.value_set_names {
        if flag.ends_with("_flag") {
            cursor.offer(flag, "declaration");
        }
    }
    let keys: std::collections::BTreeSet<_> = rules
        .kinds
        .values()
        .flat_map(registry::native_keys)
        .collect();
    for key in keys {
        if registry::native_kind(rules, key).is_some() {
            cursor.offer(key, "declaration");
        }
    }
    let mut items = cursor.finish(range);
    if bare {
        for item in &mut items {
            item.form = match item.label.as_str() {
                "scripted_trigger" | "scripted_effect" => CompletionForm::Function,
                "event_target" => CompletionForm::Target,
                "module" | "output_name" | "namespace" => CompletionForm::Assignment,
                name if name.ends_with("_flag") => CompletionForm::Assignment,
                _ => CompletionForm::Block,
            };
        }
    }
    items
}

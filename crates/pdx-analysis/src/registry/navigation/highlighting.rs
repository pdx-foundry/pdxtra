use super::{Role, collect_declarations, fields, file_definitions, split_kind};
use crate::{File, Project, ReferenceFamily, localization::KEY, registry::plain};
use pdxscript::script::syntax::{SyntaxNode, Value};
use salsa::Database;
use std::ops::Range;

/// Role of a name in the selected rule, declaration or script signature.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HighlightKind {
    Field,
    Trigger,
    Effect,
    Modifier,
    ScopeSlot,
    ScopeLink,
    Parameter,
    Translation,
    EnumMember,
    Flag,
    EventTarget,
    ScriptedVariable,
    Variable,
    GameId,
    Type,
    Namespace,
}

/// One author-written name in UTF-8 byte offsets, without quotes or sigils.
#[derive(Debug, PartialEq, Eq)]
pub struct Highlight {
    pub range: Range<usize>,
    pub kind: HighlightKind,
    pub declaration: bool,
}

impl HighlightKind {
    pub(in crate::registry) fn for_name(name: &str) -> Self {
        match split_kind(name).0 {
            "scripted_trigger" => Self::Trigger,
            "scripted_effect" => Self::Effect,
            "static_modifier" | "scripted_modifier" | "modifier" => Self::Modifier,
            KEY => Self::Translation,
            "event_target" => Self::EventTarget,
            "scripted_variable" => Self::ScriptedVariable,
            name if name.ends_with("_flag") => Self::Flag,
            _ => Self::GameId,
        }
    }
}

/// Source-ordered, non-overlapping names. A resolved name takes precedence
/// over the field rule that accepted it.
#[salsa::tracked(returns(ref), lru = 8)]
pub fn highlights(db: &dyn Database, project: Project, file: File) -> Vec<Highlight> {
    if crate::outside_build(db, project, file) {
        return Vec::new();
    }
    let path = file.path(db);
    let text = file.text(db);
    let mut result = Vec::new();
    if crate::registry::inline::script_name(path).is_some() {
        // Inline scripts only have rule context at their expansion sites.
        for &caller in project.files(db) {
            db.unwind_if_revision_cancelled();
            if file_definitions(db, project, caller)
                .definitions
                .inline
                .expanded
                > 0
            {
                collect(db, project, caller, file, &mut result);
            }
        }
    } else {
        directives(db, project, file, &mut result);
        collect(db, project, file, file, &mut result);
    }

    result.retain_mut(|token| {
        let Some(raw) = text.get(token.range.clone()) else {
            return false;
        };
        // A resolved argument or save can cover the entire @variable.
        // The variable's own site covers just its written name.
        if raw.starts_with('@') {
            return false;
        }
        if raw.starts_with('"') && raw.ends_with('"') && raw.len() >= 2 {
            token.range.start += 1;
            token.range.end -= 1;
        }
        !token.range.is_empty() && !raw.contains(['\r', '\n'])
    });
    // A linked translation can also declare a generated key at the
    // same location. As in hover, prefer the written reference.
    result.sort_by_key(|h| {
        (
            h.range.start,
            h.range.len(),
            h.kind == HighlightKind::Field,
            h.kind == HighlightKind::Translation && h.declaration,
        )
    });
    let mut end = 0;
    result.retain(|h| {
        if h.range.start < end {
            return false;
        }
        end = h.range.end;
        true
    });
    result
}

// Directives have no rule body. Only the original file supplies module names.
fn directives(db: &dyn Database, project: Project, file: File, out: &mut Vec<Highlight>) {
    let path = file.path(db);
    let rules = project.rules(db);
    let augmented = crate::engine::is_augmented(path);
    if !augmented
        && !rules
            .kinds
            .get("event_namespace")
            .is_some_and(|kind| kind.matches_path(path))
    {
        return;
    }
    let mut mark = |node: &SyntaxNode, kind, declaration| {
        out.push(Highlight {
            range: node.text_range().into(),
            kind,
            declaration,
        });
    };
    for entry in crate::parse(db, file).root().entries() {
        if entry.marker().is_some() || !entry.operator().is_some_and(|op| op.syntax().text() == "=")
        {
            continue;
        }
        let (Some(key), Some(value)) = (entry.key(), entry.value()) else {
            continue;
        };
        let key = key.syntax();
        match (key.to_string().as_str(), value) {
            ("namespace", Value::Scalar(name)) => {
                mark(key, HighlightKind::Type, false);
                mark(name.syntax(), HighlightKind::Namespace, true);
            }
            ("module", Value::Scalar(name)) if augmented => {
                mark(name.syntax(), HighlightKind::Namespace, false);
            }
            ("event_target", Value::Block(block)) if augmented => {
                mark(key, HighlightKind::Type, false);
                for field in block.entries() {
                    let (Some(key), Some(Value::Scalar(value))) = (field.key(), field.value())
                    else {
                        continue;
                    };
                    let name = key.syntax().text();
                    if name == "name" || name == "scope" {
                        mark(key.syntax(), HighlightKind::Field, false);
                    }
                    if name == "scope"
                        && crate::scope::declared_type(&rules.scopes, &plain::text(value.syntax()))
                            .is_some()
                    {
                        mark(value.syntax(), HighlightKind::Type, false);
                    }
                }
            }
            (name, Value::Scalar(_))
                if augmented && name.ends_with("_flag") && rules.value_set_names.contains(name) =>
            {
                mark(key, HighlightKind::Type, false);
            }
            _ => {}
        }
    }
}

fn collect(
    db: &dyn Database,
    project: Project,
    caller: File,
    file: File,
    result: &mut Vec<Highlight>,
) {
    let path = file.path(db);
    let text = file.text(db);
    let definitions = &file_definitions(db, project, caller).definitions;
    let index = collect_declarations(db, project, &[caller], definitions, true);
    if !pdx_localization::is_localization(path) {
        for site in fields::file_navigation_sites(db, project, caller, Some((file, result))) {
            let source = site.origin.source;
            if source.path != *path
                || index.inline_calls.contains(&source)
                || site.family == ReferenceFamily::FileName
            {
                continue;
            }
            let kind = match (&site.family, HighlightKind::for_name(&site.expected)) {
                (ReferenceFamily::ComplexEnum, _) => HighlightKind::EnumMember,
                (ReferenceFamily::Value | ReferenceFamily::ValueSetter, HighlightKind::GameId) => {
                    HighlightKind::Variable
                }
                (_, kind) => kind,
            };
            result.push(Highlight {
                range: source.range,
                kind,
                declaration: site.family.is_declaration(),
            });
        }
        for symbol in index.symbols.get(path).into_iter().flatten() {
            if matches!(symbol.kind.as_str(), "event_target" | "scripted_variable") {
                let mut range = symbol.selection.clone();
                if text.get(range.clone()).is_some_and(|s| s.starts_with('@')) {
                    range.start += 1;
                }
                result.push(Highlight {
                    range,
                    kind: HighlightKind::for_name(&symbol.kind),
                    declaration: true,
                });
            }
        }
    }
    for site in index.occurrences.get(path).into_iter().flatten() {
        if site.indirect {
            continue;
        }
        let kind = HighlightKind::for_name(&site.key.0);
        // An unpinned inline translation has a generated key. Its location
        // covers the entire string, including any real substitutions.
        if kind == HighlightKind::Translation
            && site.role == Role::Declaration
            && text
                .get(site.range.clone())
                .is_some_and(|s| s.starts_with('"'))
        {
            continue;
        }
        result.push(Highlight {
            range: site.range.clone(),
            kind,
            declaration: site.role != Role::Read,
        });
    }
}

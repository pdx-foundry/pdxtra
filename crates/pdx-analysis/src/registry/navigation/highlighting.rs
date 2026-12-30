use super::{Role, collect_declarations, fields, file_definitions, split_kind};
use crate::{File, Project, ReferenceFamily, localization::KEY};
use salsa::Database;
use std::ops::Range;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HighlightKind {
    Field,
    Function,
    Parameter,
    Translation,
    Variable,
    Definition,
}

/// One author-written name in UTF-8 byte offsets, without quotes or sigils.
#[derive(Debug, PartialEq, Eq)]
pub struct Highlight {
    pub range: Range<usize>,
    pub kind: HighlightKind,
    pub declaration: bool,
}

fn kind(name: &str) -> HighlightKind {
    match split_kind(name).0 {
        "scripted_trigger" | "scripted_effect" => HighlightKind::Function,
        KEY => HighlightKind::Translation,
        "event_target" | "scripted_variable" => HighlightKind::Variable,
        name if name.ends_with("_flag") => HighlightKind::Variable,
        _ => HighlightKind::Definition,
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
        collect(db, project, file, file, &mut result);
    }

    result.retain_mut(|token| {
        let Some(raw) = text.get(token.range.clone()) else {
            return false;
        };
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
            result.push(Highlight {
                range: source.range,
                kind: kind(&site.expected),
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
                    kind: HighlightKind::Variable,
                    declaration: true,
                });
            }
        }
    }
    for site in index.occurrences.get(path).into_iter().flatten() {
        if site.indirect {
            continue;
        }
        let kind = kind(&site.key.0);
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

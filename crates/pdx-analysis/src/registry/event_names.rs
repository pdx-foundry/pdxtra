//! An event name in a module is an alias for a game ID. The registry and
//! exported facts keep the game ID as the sole identity of the event.
use super::{fields, file_definitions, plain};
use crate::{Argument, Code, Diagnostic, File, Location, Project, Severity};
use pdxscript::script::syntax::{Entry, Kind};
use salsa::Database;
use std::collections::{BTreeMap, HashMap};

pub(super) fn is_name(text: &str) -> bool {
    text.starts_with(|c: char| c.is_alphabetic() || c == '_')
        && text.chars().all(|c| c.is_alphanumeric() || c == '_')
}

pub(super) fn is_game_id(id: &str) -> bool {
    let number = match id.rsplit_once('.') {
        Some((namespace, number))
            if !namespace.is_empty()
                && namespace
                    .chars()
                    .all(|c| c.is_alphanumeric() || matches!(c, '_' | '-' | '.')) =>
        {
            number
        }
        Some(_) => return false,
        None => id,
    };
    !number.is_empty() && number.bytes().all(|b| b.is_ascii_digit())
}

#[derive(Default, Debug, PartialEq, Eq)]
pub(super) struct Names {
    ids: BTreeMap<String, String>,
    pub diagnostics: Vec<Diagnostic>,
}

impl Names {
    pub fn get(&self, name: &str) -> Option<&String> {
        self.ids.get(name)
    }

    pub fn resolve(&self, id: String) -> String {
        self.get(&id).cloned().unwrap_or(id)
    }
}

#[salsa::tracked(returns(ref))]
pub(super) fn names(db: &dyn Database, project: Project) -> Names {
    let mut names = Names::default();
    let mut declarations = BTreeMap::<String, Location>::new();
    for &file in project.files(db) {
        if !crate::engine::is_augmented(file.path(db)) {
            continue;
        }
        let definitions = &file_definitions(db, project, file).definitions;
        let Some(events) = definitions.index.get("event") else {
            continue;
        };
        for (id, items) in events {
            for item in items {
                if item.emission.as_ref().is_none_or(|plan| plan.key.is_none()) {
                    continue;
                }
                let key = Entry::cast(item.syntax()).unwrap().key().unwrap();
                let name = plain::text(key.syntax());
                let location = item.origin_at(key.syntax().text_range().into()).source;
                let local = fields::index(db, project, false);
                let conflicts = std::iter::once(local)
                    .chain(project.libraries(db).map(|lib| &lib.ids))
                    .any(|index| {
                        index
                            .get("event")
                            .is_some_and(|ids| ids.contains_key(&name))
                    });
                let first = declarations.get(&name);
                if first.is_some() || conflicts {
                    names.diagnostics.push(Diagnostic {
                        code: Code::AmbiguousEventName,
                        severity: Severity::Error,
                        location,
                        arguments: vec![Argument::Id(name)],
                        related: first.cloned().into_iter().collect(),
                        scope_source: None,
                    });
                } else {
                    declarations.insert(name.clone(), location);
                    names.ids.insert(name, id.clone());
                }
            }
        }
    }
    names
}

// Quoted scripts and $PARAM|default$ each occupy one token. Fold their
// inner edits into that token backwards to keep byte offsets stable.
// The same argument can be checked at several insertion sites.
pub(super) fn replacements<'a>(
    db: &dyn Database,
    file: File,
    references: impl Iterator<Item = &'a (Location, String)>,
    edits: &mut HashMap<Location, String>,
) {
    let path = file.path(db);
    let mut nested = BTreeMap::new();
    for (location, id) in references {
        if location.path != *path {
            continue;
        }
        let range = &location.range;
        let token = crate::parse(db, file)
            .syntax()
            .token_at_offset((range.start as u32).into())
            .right_biased();
        if let Some(token) = token
            && matches!(token.kind(), Kind::Quoted | Kind::Word)
            && range.end < usize::from(token.text_range().end())
            && usize::from(token.text_range().start()) < range.start
        {
            nested.insert(range.start, (range.end, token, id));
        } else {
            edits.insert(location.clone(), id.clone());
        }
    }
    for (start, (end, token, id)) in nested.into_iter().rev() {
        let range: std::ops::Range<usize> = token.text_range().into();
        let inner = start - range.start..end - range.start;
        edits
            .entry(Location {
                path: path.clone(),
                range,
            })
            .or_insert_with(|| token.to_string())
            .replace_range(inner, id);
    }
}

pub(super) fn shared_argument(location: Location) -> Diagnostic {
    Diagnostic {
        code: Code::InvalidValue,
        severity: Severity::Error,
        location,
        arguments: vec![Argument::ExpectedForm(
            "an explicit game ID or an argument used only for event references".into(),
        )],
        related: vec![],
        scope_source: None,
    }
}

// Preserving an inline call leaves only its original arguments editable.
// Never rewrite a flag or another value that shares an argument with an event.
pub(super) fn check_inline<'a>(
    db: &dyn Database,
    project: Project,
    file: File,
    edits: impl Iterator<Item = &'a (Location, String)>,
    out: &mut Vec<Diagnostic>,
) {
    let mut edits = edits.peekable();
    if edits.peek().is_none() {
        return;
    }
    let definitions = &file_definitions(db, project, file).definitions;
    let Some(map) = definitions.items.iter().find_map(|item| item.map.as_ref()) else {
        return;
    };
    let mut uses = HashMap::new();
    for location in map.argument_uses() {
        *uses.entry(location).or_insert(0usize) += 1;
    }
    let mut changed = BTreeMap::new();
    for (location, _) in edits {
        let key = (&location.path, location.range.start, location.range.end);
        changed.entry(key).or_insert((location, 0usize)).1 += 1;
    }
    for (location, count) in changed.into_values() {
        if location.path != *file.path(db) || uses.get(location).is_some_and(|&total| total > count)
        {
            out.push(shared_argument(location.clone()));
        }
    }
}

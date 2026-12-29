use super::{Item, assets, definitions, fields, file_definitions, plain};
use crate::{
    Location, Project, ReferenceFamily,
    localization::{InlineSource, KEY},
};
use pdxscript::script::syntax::{Entry, Function, Value};
use salsa::Database;
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

/// All local declarations and writes reached by the token at a UTF-8 byte offset.
/// Multiple expansions of the same author token can resolve to different names.
pub fn definitions_at(
    db: &dyn Database,
    project: Project,
    path: &Path,
    offset: usize,
) -> Vec<Location> {
    let index = navigation(db, project);
    let mut result = Vec::new();
    for (source, key) in index.reads.get(path).into_iter().flatten() {
        if source.contains(&offset)
            && let Some(targets) = index.declarations.get(key)
        {
            result.extend_from_slice(targets);
        }
    }
    fields::target_destinations(
        db,
        project,
        |loc| loc.path == path && loc.range.contains(&offset),
        |target| result.push(target.clone()),
    );
    result.sort_by(|a, b| {
        (&a.path, a.range.start, a.range.end).cmp(&(&b.path, b.range.start, b.range.end))
    });
    result.dedup();
    result
}

/// Typed names reached by an author token, including expanded arguments.
pub fn definition_keys(
    db: &dyn Database,
    project: Project,
    path: &Path,
    offset: usize,
) -> std::collections::BTreeSet<Identity> {
    navigation(db, project)
        .reads
        .get(path)
        .into_iter()
        .flatten()
        .filter(|(span, _)| span.contains(&offset))
        .map(|(_, key)| key.clone())
        .collect()
}

/// Index provider declarations without running reference checks on every game file.
pub fn declaration_locations(
    db: &dyn Database,
    project: Project,
) -> BTreeMap<Identity, Vec<Location>> {
    let mut names = declarations(db, project, false);
    for site in fields::setter_sites(db, project) {
        names.declare(&site.expected, &site.id, site.origin.source);
    }
    names.declarations
}

type Identity = (String, String);

#[derive(Default, Debug, PartialEq, Eq)]
struct Navigation {
    declarations: BTreeMap<Identity, Vec<Location>>,
    reads: BTreeMap<PathBuf, Vec<(std::ops::Range<usize>, Identity)>>,
}

impl Navigation {
    fn read(&mut self, kind: &str, id: &str, location: Location) {
        self.reads
            .entry(location.path)
            .or_default()
            .push((location.range, (kind.into(), id.into())));
    }

    fn declare(&mut self, kind: &str, id: &str, location: Location) {
        self.declarations
            .entry((kind.into(), id.into()))
            .or_default()
            .push(location);
    }

    fn substitutions(
        &mut self,
        path: &Path,
        text: &str,
        start: usize,
        parameters: Option<&std::collections::BTreeSet<String>>,
    ) {
        for (name, range) in pdx_localization::references(text, start) {
            let id = name.split('|').next().unwrap();
            if parameters.is_some_and(|p| p.contains(id)) {
                continue;
            }
            self.read(
                KEY,
                id,
                Location {
                    path: path.into(),
                    range: range.start..range.start + id.len(),
                },
            );
        }
    }

    fn translations(&mut self, db: &dyn Database, project: Project, file: crate::File) {
        let path = file.path(db);
        if pdx_localization::is_localization(path) {
            for entry in pdx_localization::read(path, file.text(db)).entries {
                self.substitutions(path, entry.text, entry.text_range.start, None);
                self.declare(
                    KEY,
                    entry.key.name,
                    Location {
                        path: path.clone(),
                        range: entry.key.range,
                    },
                );
            }
        } else if crate::engine::is_augmented(path) {
            for entry in &fields::inline_entries(db, project, file).entries {
                if let InlineSource::Reference { target, .. } = &entry.source {
                    self.read(KEY, target, entry.location.clone());
                    if target != &entry.key {
                        self.declare(KEY, &entry.key, entry.location.clone());
                    }
                    continue;
                }
                let pin = entry.script.as_ref().and_then(|s| s.pin.as_ref());
                if let Some(pin) = pin {
                    self.declare(KEY, &entry.key, pin.clone());
                }
                if let InlineSource::Text {
                    translations,
                    parameters,
                } = &entry.source
                {
                    for translation in translations {
                        let loc = &translation.location;
                        if pin.is_none() {
                            self.declare(KEY, &entry.key, loc.clone());
                        }
                        self.substitutions(
                            &loc.path,
                            &translation.text,
                            loc.range.start + 1,
                            Some(parameters),
                        );
                    }
                }
            }
        }
    }
}

// Use the same name field as plain::id. An augmented marker may synthesize
// that field from the author's key, and functions have a separate name token.
fn declaration(item: &Item, kind: &pdx_rules::RegistryKind, id: &str) -> Option<Location> {
    let node = item.syntax();
    if let Some(function) = Function::cast(node.clone()) {
        return Some(item.origin_at(function.name()?.text_range().into()).source);
    }
    entry_location(item, kind, Entry::cast(node)?, id)
}

fn entry_location(
    item: &Item,
    kind: &pdx_rules::RegistryKind,
    entry: Entry,
    id: &str,
) -> Option<Location> {
    let mut name = entry.key()?.syntax().clone();
    if let Some(field) = &kind.name_field
        && !(entry.syntax().parent().is_none()
            && item
                .emission
                .as_ref()
                .is_some_and(|plan| plan.name_entry().is_some()))
        && let Some(block) = entry.value().and_then(plain::block)
        && let Some(Value::Scalar(value)) = block
            .entries()
            .find(|e| {
                e.key()
                    .is_some_and(|k| plain::text(k.syntax()).eq_ignore_ascii_case(field))
            })?
            .value()
    {
        name = value.syntax().clone();
    }
    if plain::text(&name) != id {
        return None;
    }
    let start =
        usize::from(name.text_range().start()) + usize::from(name.to_string().starts_with('"'));
    Some(item.origin_at(start..start + id.len()).source)
}

fn declarations(db: &dyn Database, project: Project, include_reads: bool) -> Navigation {
    let mut names = Navigation::default();
    let rules = project.rules(db);
    for &file in project.files(db) {
        db.unwind_if_revision_cancelled();
        names.translations(db, project, file);
        for flag in &file_definitions(db, project, file).flags {
            names.declare(&flag.kind, &flag.name, flag.location.clone());
        }
    }
    let definitions = definitions(db, project);
    fields::visit_swaps(db, project, definitions, |base, kind, item, entry, id| {
        if let Some(loc) = entry_location(item, kind, entry, &id) {
            names.declare(base, &id, loc.clone());
            for subtype in &item.subtypes {
                names.declare(&format!("{base}.{subtype}"), &id, loc.clone());
            }
        }
    });
    for (kind, ids) in &definitions.index {
        let Some(rule) = rules.kinds.get(kind) else {
            continue;
        };
        for (id, items) in ids {
            for item in items {
                if !id.is_empty()
                    && let Some(loc) = declaration(item, rule, id)
                {
                    for subtype in &item.subtypes {
                        names.declare(&format!("{kind}.{subtype}"), id, loc.clone());
                    }
                    names.declare(kind, id, loc);
                }
                if include_reads && crate::is_asset_kind(rule) {
                    assets::visit_references(kind, item, |reference, span| {
                        if let Some((kind, id)) = fields::asset_identity(&reference) {
                            names.read(kind, id, item.origin_at(span).source);
                        }
                    });
                }
            }
        }
    }
    names
}

#[salsa::tracked(returns(ref))]
fn navigation(db: &dyn Database, project: Project) -> Navigation {
    let mut names = declarations(db, project, true);
    // Resolve against available facts even in reduced mode. Absence here
    // only means no destination, and never produces a diagnostic.
    for site in fields::navigation_sites(db, project) {
        if site.expected == "event_target"
            || matches!(
                site.family,
                ReferenceFamily::FileName
                    | ReferenceFamily::ComplexEnum
                    | ReferenceFamily::ScriptedVariable
                    | ReferenceFamily::ScriptedVariableDeclaration
            )
        {
            continue;
        }
        if site.family.is_declaration() {
            names.declare(&site.expected, &site.id, site.origin.source);
        } else {
            names.read(&site.expected, &site.id, site.origin.source);
        }
    }
    names
}

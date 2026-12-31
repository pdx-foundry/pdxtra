mod highlighting;
mod images;
mod rename;
pub use highlighting::{Highlight, HighlightKind, highlights};
pub use images::{ImagePreview, image_preview};
pub use rename::{Rename, rename_at};

use super::{Item, assets, definitions, fields, file_definitions, plain};
use crate::{
    Location, Project, ReferenceFamily,
    localization::{InlineSource, KEY},
};
use pdxscript::script::syntax::{Entry, Function, Value};
use salsa::Database;
use std::{
    collections::{BTreeMap, BTreeSet, HashSet},
    ops::Range,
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
    definition_lookup(db, project, path, offset).targets
}

/// Navigation from one author token, including identities to look up in libraries.
pub struct DefinitionLookup {
    pub origin: Option<Range<usize>>,
    pub targets: Vec<Location>,
    pub keys: BTreeSet<Identity>,
}

/// Names that can be followed from this file, including unresolved uses.
/// Keep nested ranges. A substitution can be inside a larger translation.
/// Out-of-project destinations are verified only when a name is resolved.
pub fn reference_ranges(db: &dyn Database, project: Project, path: &Path) -> Vec<Range<usize>> {
    let names = navigation(db, project)
        .occurrences
        .get(path)
        .into_iter()
        .flatten()
        .filter(|site| site.role == Role::Read)
        .map(|site| site.range.clone());
    let targets = fields::target_reads(db, project)
        .filter(|site| site.path == path)
        .map(|site| site.range.clone());
    let mut ranges: Vec<_> = names.chain(targets).filter(|r| !r.is_empty()).collect();
    ranges.sort_unstable_by_key(|r| (r.start, r.end));
    ranges.dedup();
    ranges
}

pub fn definition_lookup(
    db: &dyn Database,
    project: Project,
    path: &Path,
    offset: usize,
) -> DefinitionLookup {
    let index = navigation(db, project);
    let mut result = Vec::new();
    // A substitution can be nested in a wider translation reference.
    let mut origin = index
        .at(path, offset)
        .filter(|site| site.role == Role::Read)
        .map(|site| site.range.clone())
        .min_by_key(Range::len);
    let keys = definition_keys(db, project, path, offset);
    for key in &keys {
        if let Some(targets) = index.declarations.get(key) {
            result.extend_from_slice(targets);
        }
    }
    fields::target_destinations(
        db,
        project,
        |loc| {
            if loc.path != path || !loc.range.contains(&offset) {
                return false;
            }
            if origin
                .as_ref()
                .is_none_or(|range| loc.range.len() < range.len())
            {
                origin = Some(loc.range.clone());
            }
            true
        },
        |target| result.push(target.clone()),
    );
    DefinitionLookup {
        origin,
        targets: unique_locations(result),
        keys,
    }
}

/// Known project uses at a UTF-8 byte offset, unique and sorted by path and range.
/// Set `include_declaration` to include declarations alongside reads, calls and
/// writes. A write is always a use, even when it supplies a definition.
/// Results may be partial and do not establish that a rename is safe.
pub fn references_at(
    db: &dyn Database,
    project: Project,
    path: &Path,
    offset: usize,
    include_declaration: bool,
) -> Vec<Location> {
    let index = navigation(db, project);
    // A substitution inside inline text is more specific than the enclosing
    // translation. Keep all expansions of the selected token.
    let selected = || index.at(path, offset).filter(|site| !site.indirect);
    let width = selected().map(|site| site.range.len()).min();
    let keys: BTreeSet<_> = selected()
        .filter(|site| Some(site.range.len()) == width)
        .map(|site| &site.key)
        .collect();
    let mut result = Vec::new();
    if !keys.is_empty() {
        for (path, sites) in &index.occurrences {
            db.unwind_if_revision_cancelled();
            for site in sites {
                if site.indirect || (!include_declaration && site.role == Role::Declaration) {
                    continue;
                }
                let matches = keys.contains(&site.key)
                    || (site.role == Role::Read
                        && keys
                            .iter()
                            .any(|key| index.shared_declaration(db, project, key, &site.key)));
                if matches {
                    result.push(Location {
                        path: path.clone(),
                        range: site.range.clone(),
                    });
                }
            }
        }
    }
    fields::target_references(
        db,
        project,
        |loc| loc.path == path && loc.range.contains(&offset) && !index.inline_calls.contains(loc),
        include_declaration,
        |loc| {
            if !index.inline_calls.contains(loc) {
                result.push(loc.clone());
            }
        },
    );
    unique_locations(result)
}

fn unique_locations(mut result: Vec<Location>) -> Vec<Location> {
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
) -> BTreeSet<Identity> {
    navigation(db, project)
        .at(path, offset)
        .filter(|site| site.role == Role::Read)
        .map(|site| site.key.clone())
        .collect()
}

/// Index provider declarations without running reference checks on every game file.
pub fn declaration_locations(
    db: &dyn Database,
    project: Project,
) -> BTreeMap<Identity, Vec<Location>> {
    provider_declarations(db, project).declarations
}

/// Index installed declarations and language sections. The loader supplies
/// the provider root and revision hashes separately.
pub fn provider_declarations(db: &dyn Database, project: Project) -> crate::SourceIndex {
    let mut names = declarations(db, project, false);
    for site in fields::setter_sites(db, project) {
        names.declare(&site.expected, &site.id, site.origin.source);
    }
    crate::SourceIndex {
        declarations: names.declarations,
        sections: names.sections,
        ..Default::default()
    }
}

/// A declaration in the selected project. Both byte ranges refer to its author file.
#[derive(Debug, PartialEq, Eq)]
pub struct Symbol {
    /// Game identifier, including names computed from inline arguments.
    pub name: String,
    /// Registry kind or typed name set.
    pub kind: String,
    /// More specific context such as the language of a translation.
    pub context: Option<String>,
    /// Enclosing declaration, or the selection when expansion crosses files.
    pub range: Range<usize>,
    /// Source token that supplies the name.
    pub selection: Range<usize>,
}

/// Declarations in source order, including active expansions originating in this file.
pub fn symbols<'db>(db: &'db dyn Database, project: Project, path: &Path) -> &'db [Symbol] {
    navigation(db, project)
        .symbols
        .get(path)
        .map_or(&[], Vec::as_slice)
}

type Identity = (String, String);

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Role {
    Declaration,
    Write,
    Read,
}

#[derive(Debug, PartialEq, Eq)]
struct Occurrence {
    range: Range<usize>,
    key: Identity,
    role: Role,
    // An external template literal maps to the entire local call. It can
    // lead to a definition, but does not identify a project token.
    indirect: bool,
}

#[derive(Default, Debug, PartialEq, Eq)]
struct Navigation {
    // Provider indexes only need lookup keys, not editor presentation data.
    local: bool,
    sections: crate::engine::LanguageSections,
    inline_calls: HashSet<Location>,
    symbols: BTreeMap<PathBuf, Vec<Symbol>>,
    declarations: BTreeMap<Identity, Vec<Location>>,
    occurrences: BTreeMap<PathBuf, Vec<Occurrence>>,
    // File paths are preview targets, not symbol references or rename sites.
    textures: BTreeMap<PathBuf, Vec<(Range<usize>, String)>>,
    // Alternative rule forms can hide a use from normal reference results.
    ambiguous: BTreeSet<Identity>,
}

fn split_kind(kind: &str) -> (&str, Option<&str>) {
    kind.split_once('.')
        .map_or((kind, None), |(base, sub)| (base, Some(sub)))
}

impl Navigation {
    fn texture(&mut self, location: Location, path: String) {
        if !self.inline_calls.contains(&location) {
            self.textures
                .entry(location.path)
                .or_default()
                .push((location.range, path));
        }
    }

    // A field may require a subtype while another accepts the base kind.
    // Only join different kinds if the same declaration satisfies both.
    fn shared_declaration(
        &self,
        db: &dyn Database,
        project: Project,
        a: &Identity,
        b: &Identity,
    ) -> bool {
        if a.1 != b.1 || a.0 == b.0 {
            return false;
        }
        let (base, first) = split_kind(&a.0);
        let (other, second) = split_kind(&b.0);
        if base != other {
            return false;
        }
        if let (Some(left), Some(right)) = (self.declarations.get(a), self.declarations.get(b))
            && left.iter().any(|loc| right.contains(loc))
        {
            return true;
        }
        project.libraries(db).any(|lib| {
            lib.ids
                .get(base)
                .and_then(|ids| ids.get(&a.1))
                .is_some_and(|types| {
                    first.is_none_or(|ty| types.contains(ty))
                        && second.is_none_or(|ty| types.contains(ty))
                })
        })
    }

    fn at(&self, path: &Path, offset: usize) -> impl Iterator<Item = &Occurrence> {
        self.occurrences
            .get(path)
            .into_iter()
            .flatten()
            .filter(move |site| site.range.contains(&offset))
    }

    fn read(&mut self, kind: &str, id: &str, location: Location) {
        self.record((kind.into(), id.into()), location, Role::Read);
    }

    fn declare(&mut self, kind: &str, id: &str, location: Location) {
        self.record((kind.into(), id.into()), location, Role::Declaration);
    }

    fn record(&mut self, key: Identity, location: Location, role: Role) {
        if role != Role::Read {
            self.declarations
                .entry(key.clone())
                .or_default()
                .push(location.clone());
        }
        if self.local {
            let indirect = self.inline_calls.contains(&location);
            self.occurrences
                .entry(location.path)
                .or_default()
                .push(Occurrence {
                    range: location.range,
                    key,
                    role,
                    indirect,
                });
        }
    }

    fn symbol(
        &mut self,
        kind: &str,
        name: &str,
        location: &Location,
        full: &Location,
        context: Option<&str>,
    ) {
        if !self.local || name.trim().is_empty() || self.inline_calls.contains(location) {
            return;
        }
        let range = if full.path == location.path
            && full.range.start <= location.range.start
            && location.range.end <= full.range.end
        {
            full.range.clone()
        } else {
            location.range.clone()
        };
        self.symbols
            .entry(location.path.clone())
            .or_default()
            .push(Symbol {
                name: name.into(),
                kind: kind.into(),
                context: context.map(str::to_owned),
                range,
                selection: location.range.clone(),
            });
    }

    fn translation(
        &mut self,
        key: &str,
        location: &Location,
        full: &Location,
        language: Option<&str>,
    ) {
        self.symbol(KEY, key, location, full, language);
        self.declare(KEY, key, location.clone());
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
            let mut language = None;
            for entry in pdx_localization::read(path, file.text(db)).entries {
                if !self.local && language != Some(entry.key.language) {
                    self.sections
                        .entry(path.clone())
                        .or_default()
                        .insert(entry.key.range.start, entry.key.language.into());
                    language = Some(entry.key.language);
                }
                self.substitutions(path, entry.text, entry.text_range.start, None);
                let full = Location {
                    path: path.clone(),
                    range: entry.range(),
                };
                let key = Location {
                    path: path.clone(),
                    range: entry.key.range,
                };
                self.translation(entry.key.name, &key, &full, Some(entry.key.language));
            }
        } else if crate::engine::is_augmented(path) {
            for entry in &fields::inline_entries(db, project, file).entries {
                if let InlineSource::Reference { target, .. } = &entry.source {
                    self.read(KEY, target, entry.location.clone());
                    if target != &entry.key {
                        self.translation(&entry.key, &entry.location, &entry.field, None);
                    }
                    continue;
                }
                let pin = entry.script.as_ref().and_then(|s| s.pin.as_ref());
                if let Some(pin) = pin {
                    self.translation(&entry.key, pin, &entry.field, None);
                }
                if let InlineSource::Text {
                    translations,
                    parameters,
                } = &entry.source
                {
                    for translation in translations {
                        let loc = &translation.location;
                        if pin.is_none() {
                            self.translation(
                                &entry.key,
                                loc,
                                &entry.field,
                                Some(translation.language),
                            );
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
        return Some(
            item.author_origin(function.name()?.text_range().into())
                .source,
        );
    }
    entry_location(item, kind, &Entry::cast(node)?, id)
}

fn entry_location(
    item: &Item,
    kind: &pdx_rules::RegistryKind,
    entry: &Entry,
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
    Some(item.author_origin(start..start + id.len()).source)
}

fn declarations(db: &dyn Database, project: Project, local: bool) -> Navigation {
    collect_declarations(
        db,
        project,
        project.files(db),
        definitions(db, project),
        local,
    )
}

fn collect_declarations(
    db: &dyn Database,
    project: Project,
    files: &[crate::File],
    definitions: &crate::Definitions,
    local: bool,
) -> Navigation {
    let mut names = Navigation {
        local,
        ..Navigation::default()
    };
    // External inline literals have the whole call as their diagnostic
    // location. Only distinct project tokens can be symbols or references.
    if local {
        for &file in files {
            names
                .inline_calls
                .extend(file_definitions(db, project, file).sites.iter().cloned());
        }
    }
    let rules = project.rules(db);
    for &file in files {
        db.unwind_if_revision_cancelled();
        names.translations(db, project, file);
        let definitions = file_definitions(db, project, file);
        if local {
            for target in &definitions.targets {
                names.symbol(
                    "event_target",
                    &target.name,
                    &target.location,
                    &target.full,
                    Some(&target.scope),
                );
            }
            definitions
                .variables
                .visit_declarations(file.path(db), |name, selection, full| {
                    names.symbol(
                        "scripted_variable",
                        &format!("@{name}"),
                        &selection,
                        &full,
                        None,
                    );
                });
        }
        for flag in &definitions.flags {
            let full = Location {
                path: flag.location.path.clone(),
                range: flag.range.clone(),
            };
            names.symbol(&flag.kind, &flag.name, &flag.location, &full, None);
            names.declare(&flag.kind, &flag.name, flag.location.clone());
        }
    }
    fields::visit_swaps(db, project, definitions, |base, kind, item, entry, id| {
        if let Some(loc) = entry_location(item, kind, &entry, &id) {
            if local {
                let full = item.origin_at(entry.syntax().text_range().into()).source;
                names.symbol(base, &id, &loc, &full, Some(&kind.name));
            }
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
                if local
                    && rule.type_per_file
                    && rule.name_field.is_none()
                    && item.emission.is_none()
                {
                    // A file stem has no token to select inside the document.
                    let full = &item.origin.source;
                    let mut start = full.clone();
                    start.range.end = start.range.start;
                    names.symbol(kind, id, &start, full, None);
                } else if !id.is_empty()
                    && let Some(loc) = declaration(item, rule, id)
                {
                    if local {
                        let context = item
                            .subtypes
                            .iter()
                            .map(String::as_str)
                            .collect::<Vec<_>>()
                            .join(", ");
                        names.symbol(
                            kind,
                            id,
                            &loc,
                            &item.origin.source,
                            (!context.is_empty()).then_some(context.as_str()),
                        );
                    }
                    for subtype in &item.subtypes {
                        names.declare(&format!("{kind}.{subtype}"), id, loc.clone());
                    }
                    names.declare(kind, id, loc);
                }
                if local && crate::is_asset_kind(rule) {
                    assets::visit_references(kind, item, |reference, span| {
                        if let Some((kind, id)) = fields::asset_identity(&reference) {
                            names.read(kind, id, item.author_origin(span).source);
                        } else if let assets::AssetReference::SpriteTexture(path)
                        | assets::AssetReference::MeshTexture(path) = reference
                        {
                            names.texture(item.author_origin(span).source, path);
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
    fields::visit_setter_symbols(db, project, |kind, id, source| {
        names.symbol(kind, id, source, source, None);
    });
    for site in fields::navigation_sites(db, project, &mut names.ambiguous) {
        if site.family == ReferenceFamily::FileName {
            names.texture(site.origin.source, site.id);
            continue;
        }
        if site.expected == "event_target"
            || matches!(
                site.family,
                ReferenceFamily::ComplexEnum
                    | ReferenceFamily::ScriptedVariable
                    | ReferenceFamily::ScriptedVariableDeclaration
            )
        {
            continue;
        }
        let role = if site.family.is_declaration() {
            Role::Write
        } else {
            Role::Read
        };
        names.record((site.expected, site.id), site.origin.source, role);
    }
    for symbols in names.symbols.values_mut() {
        symbols.sort_by(|a, b| {
            (a.selection.start, a.selection.end, &a.kind, &a.name).cmp(&(
                b.selection.start,
                b.selection.end,
                &b.kind,
                &b.name,
            ))
        });
        symbols.dedup();
    }
    names
}

// Prefer a substitution or link target to a generated declaration at the same
// position. A quoted augmented literal declares text, it is not a key use.
pub(super) fn translation_at(
    db: &dyn Database,
    project: Project,
    file: crate::File,
    offset: usize,
) -> Option<(Range<usize>, &str)> {
    let index = file_translations(db, project, file);
    let candidates = || {
        index
            .at(file.path(db), offset)
            .filter(|site| !site.indirect)
    };
    let rank = |site: &Occurrence| (site.range.len(), site.role != Role::Read);
    let first = candidates().min_by_key(|site| rank(site))?;
    if candidates().any(|site| rank(site) == rank(first) && site.key != first.key)
        || (first.role == Role::Declaration && file.text(db)[first.range.clone()].starts_with('"'))
    {
        return None;
    }
    Some((first.range.clone(), &first.key.1))
}

#[salsa::tracked(returns(ref), lru = 4)]
fn file_translations(db: &dyn Database, project: Project, file: crate::File) -> Navigation {
    let mut index = Navigation {
        local: true,
        ..Default::default()
    };
    index.translations(db, project, file);
    if !pdx_localization::is_localization(file.path(db)) {
        index
            .inline_calls
            .extend(file_definitions(db, project, file).sites.iter().cloned());
        for site in fields::file_navigation_sites(db, project, file, None) {
            if site.expected == KEY && site.origin.source.path == *file.path(db) {
                index.read(KEY, &site.id, site.origin.source);
            }
        }
    }
    index
}

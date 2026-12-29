use crate::{Argument, Code, Diagnostic, Item, Location, Project, Severity};
use pdx_localization::{Key, Layer};
use pdx_rules::{RegistryKind, RuleOption};
use pdxscript::script::syntax::Entry;
use salsa::Database;
#[cfg(feature = "vanilla-cache")]
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    ops::Range,
    path::PathBuf,
};

pub const KEY: &str = "localization_key";

/// Keys and the language sections that supply them. No translation text.
pub type Keys = BTreeMap<String, BTreeSet<(String, Layer)>>;

#[cfg_attr(feature = "vanilla-cache", derive(Serialize, Deserialize))]
#[derive(Default, Debug, PartialEq, Eq)]
pub struct Localization {
    pub usable: Keys,
    pub incomplete: Keys,
}

const ENGLISH: &str = "l_english";

#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct InlineEntries {
    pub entries: Vec<InlineEntry>,
    // Even an invalid added field must stay out of script if its error is suppressed.
    pub omitted: Vec<Location>,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct InlineEntry {
    pub location: Location,
    pub text: String,
    pub parameters: BTreeSet<String>,
    pub source: InlineSource,
    pub key: String,
}

impl InlineEntry {
    fn invalid(&self, expected: &str) -> Diagnostic {
        Diagnostic {
            code: Code::InvalidValue,
            severity: Severity::Error,
            location: self.location.clone(),
            arguments: vec![Argument::ExpectedForm(expected.into())],
            scope_source: None,
            related: vec![],
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum InlineSource {
    Native { script_key: String },
    FixedText,
    Reference(String),
}

/// One generated language section.
#[derive(Debug, PartialEq, Eq)]
pub struct LocalizationFile {
    /// Section marker, including the `l_` prefix.
    pub language: String,
    /// Translation text in key order.
    pub entries: BTreeMap<String, String>,
}

/// Translations grouped by destination and edits to generated scripts.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct LocalizationOutput {
    /// Original entry contents in key order, excluding hand-written duplicates.
    pub files: BTreeMap<PathBuf, LocalizationFile>,
    /// Added fields to omit entirely from the native script.
    pub omitted: HashSet<Location>,
    /// Script values to write in place of quoted source scalars.
    pub replacements: HashMap<Location, String>,
}

#[derive(Default, PartialEq, Eq)]
pub(crate) struct Report {
    pub keys: std::sync::Arc<Localization>,
    pub conflicts: Vec<Diagnostic>,
    pub inline_diagnostics: Vec<Diagnostic>,
    pub output: LocalizationOutput,
}

struct Translation<'a> {
    text: &'a str,
    file: crate::File,
    range: Range<usize>,
}

#[derive(Default)]
struct Catalog<'a> {
    keys: Localization,
    first: BTreeMap<(&'a str, &'a str, Layer), Translation<'a>>,
}

impl<'a> Catalog<'a> {
    // Hand-written files register first so an identical entry never needs emitting.
    fn register(
        &mut self,
        db: &dyn Database,
        file: crate::File,
        key: Key<'a>,
        text: &'a str,
        diagnostics: &mut Vec<Diagnostic>,
    ) -> bool {
        use std::collections::btree_map::Entry;
        match self.first.entry((key.name, key.language, key.layer)) {
            Entry::Vacant(slot) => {
                slot.insert(Translation {
                    text,
                    file,
                    range: key.range,
                });
                self.keys
                    .usable
                    .entry(key.name.into())
                    .or_default()
                    .insert((key.language.into(), key.layer));
                true
            }
            Entry::Occupied(slot) => {
                let first = slot.get();
                if first.text != text {
                    diagnostics.push(Diagnostic {
                        code: Code::LocalizationConflict,
                        severity: Severity::Error,
                        location: Location {
                            path: file.path(db).clone(),
                            range: key.range,
                        },
                        scope_source: None,
                        related: vec![Location {
                            path: first.file.path(db).clone(),
                            range: first.range.clone(),
                        }],
                        arguments: vec![Argument::Id(key.name.into())],
                    });
                }
                false
            }
        }
    }
}

#[salsa::tracked(returns(ref))]
pub(crate) fn report(db: &dyn Database, project: Project) -> Report {
    let mut catalog = Catalog::default();
    let mut conflicts = Vec::new();
    for &file in project.files(db) {
        let path = file.path(db);
        if !pdx_localization::is_localization(path) {
            continue;
        }
        let parsed = pdx_localization::read(path, file.text(db));
        for key in parsed.incomplete {
            catalog
                .keys
                .incomplete
                .entry(key.name.into())
                .or_default()
                .insert((key.language.into(), key.layer));
        }
        for entry in parsed.entries {
            catalog.register(db, file, entry.key, entry.text, &mut conflicts);
        }
    }

    let mut generated = Generated {
        db,
        project,
        catalog,
        output: LocalizationOutput::default(),
        diagnostics: Vec::new(),
    };
    let mut links: BTreeMap<&str, Vec<_>> = BTreeMap::new();
    for &file in project.files(db) {
        if !crate::engine::is_augmented(file.path(db)) {
            continue;
        }
        let inline = crate::registry::fields::inline_entries(db, project, file);
        generated
            .output
            .omitted
            .extend(inline.omitted.iter().cloned());
        for entry in &inline.entries {
            if !pdxscript::script::is_bare_token(&entry.key)
                || entry.key.contains(':')
                || entry.text.contains(['\r', '\n'])
            {
                generated
                    .diagnostics
                    .push(entry.invalid("a valid localization key and single-line text"));
                continue;
            }
            match &entry.source {
                InlineSource::Native { script_key } => {
                    generated
                        .output
                        .replacements
                        .insert(entry.location.clone(), script_key.clone());
                }
                InlineSource::FixedText => {}
                InlineSource::Reference(target) => {
                    if *target == entry.key {
                        continue;
                    }
                    if !pdx_localization::is_reference_key(target) {
                        generated
                            .diagnostics
                            .push(entry.invalid("a key usable in a localization substitution"));
                        continue;
                    }
                    links.entry(&entry.key).or_default().push(Link {
                        file,
                        entry,
                        target,
                    });
                    continue;
                }
            }
            generated.register(file, entry, ENGLISH);
        }
    }
    generated.resolve_links(links);
    let Generated {
        catalog,
        output,
        diagnostics: inline_diagnostics,
        ..
    } = generated;
    Report {
        keys: catalog.keys.into(),
        conflicts,
        output,
        inline_diagnostics,
    }
}

struct Link<'a> {
    file: crate::File,
    entry: &'a InlineEntry,
    target: &'a str,
}

struct Generated<'a> {
    db: &'a dyn Database,
    project: Project,
    catalog: Catalog<'a>,
    output: LocalizationOutput,
    diagnostics: Vec<Diagnostic>,
}

impl<'a> Generated<'a> {
    fn register(&mut self, file: crate::File, entry: &'a InlineEntry, language: &'a str) {
        let location = &entry.location;
        let key = Key {
            name: &entry.key,
            language,
            layer: Layer::Ordinary,
            range: location.range.clone(),
        };
        if !self
            .catalog
            .register(self.db, file, key, &entry.text, &mut self.diagnostics)
        {
            return;
        }
        let Some(path) = crate::localization_output_path(self.db, self.project, file, language)
        else {
            self.diagnostics.push(Diagnostic {
                code: Code::InvalidOutputName,
                severity: Severity::Error,
                location: location.clone(),
                arguments: vec![],
                scope_source: None,
                related: vec![],
            });
            return;
        };
        let section = self.output.files.entry(path.clone()).or_insert_with(|| {
            if let Some(error) =
                crate::registry::output_conflict(self.db, self.project, &path, location)
            {
                self.diagnostics.push(error);
            }
            LocalizationFile {
                language: language.into(),
                entries: BTreeMap::new(),
            }
        });
        section
            .entries
            .insert(entry.key.clone(), entry.text.clone());
    }

    // A generated key may itself be a target. Resolve targets first so
    // languages propagate across files regardless of declaration order.
    fn resolve_links(&mut self, links: BTreeMap<&'a str, Vec<Link<'a>>>) {
        let edges = links
            .iter()
            .map(|(&key, entries)| (key, entries.iter().map(|link| link.target).collect()))
            .collect();
        for group in crate::registry::fields::components(&edges) {
            if group.len() > 1 {
                let cycle: BTreeSet<_> = group.into_iter().collect();
                for key in &cycle {
                    for link in &links[key] {
                        if cycle.contains(link.target) {
                            self.diagnostics
                                .push(link.entry.invalid("a non-circular localization reference"));
                        }
                    }
                }
                continue;
            }
            for link in &links[group[0]] {
                for language in self.languages(link.target) {
                    self.register(link.file, link.entry, language);
                }
            }
        }
    }

    fn languages(&self, target: &str) -> BTreeSet<&'static str> {
        let libraries = self
            .project
            .libraries(self.db)
            .map(|f| f.localization.as_ref());
        std::iter::once(&self.catalog.keys)
            .chain(libraries)
            .filter_map(|source| source.usable.get(target))
            .flatten()
            .filter_map(|(language, _)| {
                pdx_localization::LANGUAGES
                    .iter()
                    .copied()
                    .find(|&l| l == language)
            })
            .collect()
    }
}

// A text-only edit need not invalidate every file that checks a localization key.
#[salsa::tracked(returns(ref))]
fn key_index(db: &dyn Database, project: Project) -> std::sync::Arc<Localization> {
    report(db, project).keys.clone()
}

pub fn localization(db: &dyn Database, project: Project) -> &Localization {
    key_index(db, project)
}

pub(crate) fn check_inline_references(
    db: &dyn Database,
    project: Project,
    out: &mut Vec<Diagnostic>,
) {
    let lookup = Lookup::new(db, project);
    for &file in project.files(db) {
        if !crate::engine::is_augmented(file.path(db)) {
            continue;
        }
        for entry in &crate::registry::fields::inline_entries(db, project, file).entries {
            if let InlineSource::Reference(target) = &entry.source {
                if let Some(code) = lookup.missing(target) {
                    out.push(lookup.reference_error(target, code, entry.location.clone()));
                }
                continue;
            }
            let start = entry.location.range.start + 1;
            for (token, range) in pdx_localization::references(&entry.text, start) {
                let key = token.split_once('|').map_or(token, |(name, _)| name);
                if entry.parameters.contains(key) {
                    continue;
                }
                let Some(code) = lookup.missing(key) else {
                    continue;
                };
                // Bare uppercase placeholders and positional values can be supplied by the game.
                if code == Code::UnknownReference
                    && !key.contains('.')
                    && !key.bytes().any(|b| b.is_ascii_lowercase())
                {
                    continue;
                }
                let location = Location {
                    path: entry.location.path.clone(),
                    range: range.start..range.start + key.len(),
                };
                out.push(lookup.reference_error(key, code, location));
            }
        }
    }
}

// A missing key can have hundreds of thousands of candidates. Build this
// index only for a diagnostic that asks for a spelling suggestion.
#[salsa::tracked(returns(ref))]
fn keys_by_length(db: &dyn Database, project: Project) -> BTreeMap<usize, Vec<String>> {
    let mut lengths = BTreeMap::<usize, Vec<String>>::new();
    let libraries = project.libraries(db).map(|f| f.localization.as_ref());
    for source in std::iter::once(localization(db, project)).chain(libraries) {
        for key in source.usable.keys() {
            lengths.entry(key.len()).or_default().push(key.clone());
        }
    }
    lengths
}

pub(crate) struct Lookup<'a> {
    db: &'a dyn Database,
    project: Project,
    local: &'a Localization,
    libraries: Vec<&'a Localization>,
}

impl<'a> Lookup<'a> {
    pub fn new(db: &'a dyn Database, project: Project) -> Self {
        Self {
            db,
            project,
            local: localization(db, project),
            libraries: project
                .libraries(db)
                .map(|f| f.localization.as_ref())
                .collect(),
        }
    }

    pub fn missing(&self, key: &str) -> Option<Code> {
        if self.local.usable.contains_key(key)
            || self.libraries.iter().any(|l| l.usable.contains_key(key))
        {
            None
        } else if self
            .libraries
            .iter()
            .any(|l| l.incomplete.contains_key(key))
        {
            Some(Code::IncompleteLocalization)
        } else {
            Some(Code::UnknownReference)
        }
    }

    pub fn arguments(&self, key: &str, suggest: bool) -> Vec<Argument> {
        let mut args = vec![Argument::Id(key.into()), Argument::ExpectedKind(KEY.into())];
        if suggest
            && let Some(near) = crate::suggestions::nearest(
                key,
                keys_by_length(self.db, self.project)
                    .range(key.len().saturating_sub(2)..=key.len() + 2)
                    .flat_map(|(_, keys)| keys),
            )
        {
            args.push(Argument::SuggestedId(near.clone()));
        }
        args
    }

    fn reference_error(&self, key: &str, code: Code, location: Location) -> Diagnostic {
        let unknown = code == Code::UnknownReference;
        Diagnostic {
            code,
            severity: if unknown {
                Severity::Error
            } else {
                Severity::Warning
            },
            location,
            arguments: self.arguments(key, unknown),
            related: vec![],
            scope_source: None,
        }
    }

    pub fn definition(
        &self,
        kind: &RegistryKind,
        id: &str,
        item: &Item,
        supplied: &[InlineEntry],
        out: &mut Vec<Diagnostic>,
        counts: &mut [usize; 3],
    ) {
        let basic_trait = basic_leader_trait(kind, id, item);
        for rule in fixed_rules(kind, item) {
            let pattern = &rule.value_form;
            let key = derived_key(pattern, id);
            if supplied.iter().any(|entry| entry.key == key) {
                continue;
            }
            let mut missing = self.missing(&key);
            if missing == Some(Code::UnknownReference)
                && let Some(base) = basic_trait
            {
                missing = self.missing(&derived_key(pattern, base));
            }
            let Some(code) = missing else {
                continue;
            };
            let option = if rule.options.contains(&RuleOption::Required) {
                0
            } else if rule.options.contains(&RuleOption::Optional) {
                1
            } else {
                2
            };
            if code == Code::UnknownReference {
                counts[option] += 1;
            }
            if option == 1 {
                continue;
            }
            let severity = if option == 0 && code == Code::UnknownReference {
                Severity::Error
            } else {
                Severity::Warning
            };
            let origin = Entry::cast(item.syntax())
                .and_then(|e| e.key())
                .map(|k| item.origin_at(k.syntax().text_range().into()))
                .unwrap_or_else(|| item.origin.clone());
            let mut related = Vec::new();
            if let Some(crate::ExpansionFrame::Call(call)) = origin.expansion.first() {
                related.push(call.clone());
            }
            out.push(Diagnostic {
                code,
                severity,
                location: origin.source,
                scope_source: None,
                related,
                arguments: self.arguments(&key, false),
            });
        }
    }
}

// Bare field paths select script values, not ID templates.
pub(crate) fn fixed_rules<'a>(
    kind: &'a RegistryKind,
    item: &Item,
) -> impl Iterator<Item = &'a pdx_rules::Rule> {
    kind.localisation
        .iter()
        .flat_map(|block| item.applicable_rules(block.children()))
        .filter(|rule| rule.value_form.contains('$'))
}

pub(crate) fn derived_key(pattern: &str, id: &str) -> String {
    match pattern.strip_suffix("|u") {
        Some(base) => base.replace('$', id).to_ascii_uppercase(),
        None => pattern.replace('$', id),
    }
}

/// Names the trait whose text a tiered leader trait uses when it has none.
///
/// The game's `InternalGetTraitLoc` (4.5.2) looks up the exact key first. It
/// then strips only `_2` or `_3` and appends `tier_2_suffix` or `tier_3_suffix`
/// to the basic text. Version 4.6.2 still has both suffix texts.
fn basic_leader_trait<'a>(kind: &RegistryKind, id: &'a str, item: &Item) -> Option<&'a str> {
    if kind.name != "trait" || !item.subtypes.contains("leader_trait") {
        return None;
    }

    id.strip_suffix("_2").or_else(|| id.strip_suffix("_3"))
}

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

#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct InlineEntries {
    pub entries: Vec<InlineEntry>,
    // Even an invalid added field must stay out of script if its error is suppressed.
    pub omitted: Vec<Location>,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct InlineEntry {
    pub field: Location,
    pub location: Location,
    pub script: Option<ScriptKey>,
    pub source: InlineSource,
    pub key: String,
}

pub(crate) fn valid_key(key: &str) -> bool {
    pdxscript::script::is_bare_token(key) && !key.contains(':')
}

fn invalid(location: &Location, expected: &str) -> Diagnostic {
    Diagnostic {
        code: Code::InvalidValue,
        severity: Severity::Error,
        location: location.clone(),
        arguments: vec![Argument::ExpectedForm(expected.into())],
        scope_source: None,
        related: vec![],
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct ScriptKey {
    pub value: String,
    pub pin: Option<Location>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum InlineSource {
    Text {
        translations: Vec<InlineText>,
        parameters: BTreeSet<String>,
    },
    Reference {
        target: String,
        text: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct InlineText {
    pub language: &'static str,
    pub location: Location,
    pub text: String,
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
    /// Script values to write in place of quoted text and language blocks.
    pub replacements: HashMap<Location, String>,
}

#[derive(Default, PartialEq, Eq)]
pub(crate) struct Report {
    pub keys: std::sync::Arc<Localization>,
    pub conflicts: Vec<Diagnostic>,
    ambiguous: Keys,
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
    ambiguous: Keys,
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
                    self.ambiguous
                        .entry(key.name.into())
                        .or_default()
                        .insert((key.language.into(), key.layer));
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
        owners: BTreeMap::new(),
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
            if let Some(link) = generated.add_entry(file, entry) {
                links.entry(&entry.key).or_default().push(link);
            }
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
        ambiguous: catalog.ambiguous,
        conflicts,
        output,
        inline_diagnostics,
    }
}

fn pin_collision(first: &InlineEntry, second: &InlineEntry) -> Option<Diagnostic> {
    let pin = |entry: &InlineEntry| entry.script.as_ref()?.pin.clone();
    let (location, related) = if let Some(location) = pin(second) {
        (
            location,
            pin(first).unwrap_or_else(|| first.location.clone()),
        )
    } else {
        (pin(first)?, second.location.clone())
    };
    Some(Diagnostic {
        code: Code::DuplicateLocalizationKey,
        severity: Severity::Error,
        location,
        related: vec![related],
        arguments: vec![Argument::Id(first.key.clone())],
        scope_source: None,
    })
}

struct Link<'a> {
    file: crate::File,
    entry: &'a InlineEntry,
    target: &'a str,
    text: &'a str,
}

struct Generated<'a> {
    db: &'a dyn Database,
    project: Project,
    catalog: Catalog<'a>,
    owners: BTreeMap<&'a str, &'a InlineEntry>,
    output: LocalizationOutput,
    diagnostics: Vec<Diagnostic>,
}

impl<'a> Generated<'a> {
    // Register supplied translations immediately. A link needs the complete
    // set of languages from its target, which may be in a later module.
    fn add_entry(&mut self, file: crate::File, entry: &'a InlineEntry) -> Option<Link<'a>> {
        if !valid_key(&entry.key) {
            self.diagnostics
                .push(invalid(&entry.location, "a valid localization key"));
            return None;
        }
        if let Some(script) = &entry.script {
            self.output
                .replacements
                .insert(entry.location.clone(), script.value.clone());
        }
        if let InlineSource::Reference { target, .. } = &entry.source {
            if *target == entry.key {
                return None;
            }
            if !pdx_localization::is_reference_key(target) {
                self.diagnostics.push(invalid(
                    &entry.location,
                    "a key usable in a localization substitution",
                ));
                return None;
            }
        }
        // A pin claims the key across languages, even for identical text.
        let first = *self.owners.entry(&entry.key).or_insert(entry);
        if first.location != entry.location
            && let Some(error) = pin_collision(first, entry)
        {
            // A duplicate pin cannot choose the first spelling for hover.
            self.catalog
                .ambiguous
                .entry(entry.key.clone())
                .or_default()
                .extend(
                    pdx_localization::LANGUAGES
                        .iter()
                        .map(|lang| (lang.to_string(), Layer::Ordinary)),
                );
            self.diagnostics.push(error);
            return None;
        }
        match &entry.source {
            InlineSource::Text { translations, .. } => {
                for translation in translations {
                    if translation.text.contains(['\r', '\n']) {
                        self.diagnostics.push(invalid(
                            &translation.location,
                            "single-line localization text",
                        ));
                        continue;
                    }
                    self.register(
                        file,
                        &entry.key,
                        translation.language,
                        &translation.text,
                        &translation.location,
                    );
                }
                None
            }
            InlineSource::Reference { target, text } => Some(Link {
                file,
                entry,
                target,
                text,
            }),
        }
    }

    fn register(
        &mut self,
        file: crate::File,
        name: &'a str,
        language: &'a str,
        text: &'a str,
        location: &Location,
    ) {
        let key = Key {
            name,
            language,
            layer: Layer::Ordinary,
            range: location.range.clone(),
        };
        if !self
            .catalog
            .register(self.db, file, key, text, &mut self.diagnostics)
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
        section.entries.insert(name.into(), text.into());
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
                            self.diagnostics.push(invalid(
                                &link.entry.location,
                                "a non-circular localization reference",
                            ));
                        }
                    }
                }
                continue;
            }
            for link in &links[group[0]] {
                for language in self.languages(link.target) {
                    self.register(
                        link.file,
                        &link.entry.key,
                        language,
                        link.text,
                        &link.entry.location,
                    );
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
            let (translations, parameters) = match &entry.source {
                InlineSource::Text {
                    translations,
                    parameters,
                } => (translations, parameters),
                InlineSource::Reference { target, .. } => {
                    if let Some(code) = lookup.missing(target) {
                        out.push(lookup.reference_error(target, code, entry.location.clone()));
                    }
                    continue;
                }
            };
            for translation in translations {
                let start = translation.location.range.start + 1;
                for (token, range) in pdx_localization::references(&translation.text, start) {
                    let key = token.split_once('|').map_or(token, |(name, _)| name);
                    if parameters.contains(key) {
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
                        path: translation.location.path.clone(),
                        range: range.start..range.start + key.len(),
                    };
                    out.push(lookup.reference_error(key, code, location));
                }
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
pub(crate) fn basic_leader_trait<'a>(
    kind: &RegistryKind,
    id: &'a str,
    item: &Item,
) -> Option<&'a str> {
    if kind.name != "trait" || !item.subtypes.contains("leader_trait") {
        return None;
    }

    id.strip_suffix("_2").or_else(|| id.strip_suffix("_3"))
}

// No provider order is implied. An unavailable or conflicting entry at
// the selected layer must not make a different text look authoritative.
#[derive(Default)]
struct Preview(BTreeMap<String, (Layer, Option<String>)>);

impl Preview {
    fn add(&mut self, language: &str, layer: Layer, text: Option<&str>) {
        use std::collections::btree_map::Entry;
        match self.0.entry(language.into()) {
            Entry::Vacant(slot) => {
                slot.insert((layer, text.map(str::to_owned)));
            }
            Entry::Occupied(mut slot) => {
                let (prior, value) = slot.get_mut();
                if layer > *prior {
                    *prior = layer;
                    *value = text.map(str::to_owned);
                } else if layer == *prior && value.as_deref() != text {
                    *value = None;
                }
            }
        }
    }

    fn file(&mut self, path: &std::path::Path, source: &str, key: &str) {
        for entry in pdx_localization::read(path, source).entries {
            if entry.key.name == key {
                self.add(entry.key.language, entry.key.layer, Some(entry.text));
            }
        }
    }
}

pub(crate) fn preview(
    db: &dyn Database,
    project: Project,
    key: &str,
    read: impl Fn(&crate::Facts, &std::path::Path) -> Option<std::sync::Arc<str>>,
) -> String {
    let mut preview = Preview::default();
    let local = report(db, project);
    for &file in project.files(db) {
        if pdx_localization::is_localization(file.path(db)) && file.text(db).contains(key) {
            preview.file(file.path(db), file.text(db), key);
        }
    }
    for section in local.output.files.values() {
        if let Some(text) = section.entries.get(key) {
            preview.add(&section.language, Layer::Ordinary, Some(text));
        }
    }
    for (language, layer) in local.ambiguous.get(key).into_iter().flatten() {
        preview.add(language, *layer, None);
    }
    let identity = (KEY.into(), key.to_owned());
    for provider in project.libraries(db) {
        let Some(languages) = provider.localization.usable.get(key) else {
            continue;
        };
        let mut installed = Preview::default();
        if let Some(index) = &provider.sources
            && let Some(locations) = index.declarations.get(&identity)
        {
            for group in locations.chunk_by(|a, b| a.path == b.path) {
                db.unwind_if_revision_cancelled();
                let path = &group[0].path;
                if let Some(text) = read(provider, path) {
                    installed.file(path, &text, key);
                } else if let Some(sections) = index.sections.get(path) {
                    // A filename may list several languages. Only block the
                    // ones that actually supplied this key at indexing time.
                    for location in group {
                        if let Some((_, language)) =
                            sections.range(..=location.range.start).next_back()
                        {
                            installed.add(language, pdx_localization::layer(path), None);
                        }
                    }
                }
            }
        }
        for (language, layer) in languages {
            let text = installed
                .0
                .get(language)
                .filter(|(found, _)| found == layer)
                .and_then(|(_, text)| text.as_deref());
            preview.add(language, *layer, text);
        }
    }
    let mut lines = vec![format!("{key} (localization key)")];
    for (language, (layer, text)) in preview.0 {
        let Some(text) = text else { continue };
        let layer = match layer {
            Layer::Ordinary => "ordinary",
            Layer::Replacement => "replacement",
        };
        lines.push(format!("{language} ({layer}): {text}"));
    }
    lines.join("\n")
}

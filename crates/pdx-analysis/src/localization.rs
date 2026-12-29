use crate::{Argument, Code, Diagnostic, Item, Location, Project, Severity};
use pdx_localization::{Key, Layer};
use pdx_rules::{RegistryKind, RuleOption};
use pdxscript::script::syntax::Entry;
use salsa::Database;
#[cfg(feature = "vanilla-cache")]
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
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

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct InlineEntry {
    pub location: Location,
    pub text: String,
    pub script_key: String,
    pub key: String,
}

/// English translations grouped by destination, and their uses in generated scripts.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct LocalizationOutput {
    /// Original entry contents in key order, excluding hand-written duplicates.
    pub files: BTreeMap<PathBuf, BTreeMap<String, String>>,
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

    let mut output = LocalizationOutput::default();
    let mut inline_diagnostics = Vec::new();
    for &file in project.files(db) {
        if !crate::engine::is_augmented(file.path(db)) {
            continue;
        }
        for entry in crate::registry::fields::inline_entries(db, project, file) {
            let location = &entry.location;
            if !pdxscript::script::is_bare_token(&entry.key)
                || entry.key.contains(':')
                || entry.text.contains(['\r', '\n'])
            {
                inline_diagnostics.push(Diagnostic {
                    code: Code::InvalidValue,
                    severity: Severity::Error,
                    location: location.clone(),
                    arguments: vec![Argument::ExpectedForm(
                        "a valid localization key and single-line text".into(),
                    )],
                    scope_source: None,
                    related: vec![],
                });
                continue;
            }
            output
                .replacements
                .insert(location.clone(), entry.script_key.clone());
            let key = Key {
                name: &entry.key,
                language: ENGLISH,
                layer: Layer::Ordinary,
                range: location.range.clone(),
            };
            if !catalog.register(db, file, key, &entry.text, &mut inline_diagnostics) {
                continue;
            }
            let Some(path) = crate::localization_output_path(db, project, file, ENGLISH) else {
                inline_diagnostics.push(Diagnostic {
                    code: Code::InvalidOutputName,
                    severity: Severity::Error,
                    location: location.clone(),
                    arguments: vec![],
                    scope_source: None,
                    related: vec![],
                });
                break;
            };
            let entries = output.files.entry(path.clone()).or_default();
            if entries.is_empty()
                && let Some(error) = crate::registry::output_conflict(db, project, &path, location)
            {
                inline_diagnostics.push(error);
            }
            entries.insert(entry.key.clone(), entry.text.clone());
        }
    }
    Report {
        keys: catalog.keys.into(),
        conflicts,
        output,
        inline_diagnostics,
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
        for entry in crate::registry::fields::inline_entries(db, project, file) {
            let start = entry.location.range.start + 1;
            for (token, range) in pdx_localization::references(&entry.text, start) {
                let key = token.split_once('|').map_or(token, |(name, _)| name);
                if key.is_empty()
                    || !key
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b))
                {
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
                let unknown = code == Code::UnknownReference;
                out.push(Diagnostic {
                    code,
                    severity: if unknown {
                        Severity::Error
                    } else {
                        Severity::Warning
                    },
                    location: Location {
                        path: entry.location.path.clone(),
                        range: range.start..range.start + key.len(),
                    },
                    arguments: lookup.arguments(key, unknown),
                    related: vec![],
                    scope_source: None,
                });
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

    pub fn definition(
        &self,
        kind: &RegistryKind,
        id: &str,
        item: &Item,
        out: &mut Vec<Diagnostic>,
        counts: &mut [usize; 3],
    ) {
        let basic_trait = basic_leader_trait(kind, id, item);
        for block in &kind.localisation {
            for rule in item.applicable_rules(block.children()) {
                // Bare field paths select script values, not ID templates.
                let pattern = &rule.value_form;
                if !pattern.contains('$') {
                    continue;
                }
                let key = derived_key(pattern, id);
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
}

fn derived_key(pattern: &str, id: &str) -> String {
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

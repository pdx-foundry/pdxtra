#[cfg(feature = "vanilla-cache")]
use serde::{Deserialize, Serialize};
use std::{path::PathBuf, sync::Arc};

use pdx_rules::Rules;
use pdxscript::script::{Mode, Parse, parse_syntax};
use salsa::Database;

use crate::{Code, Diagnostic, Location, Severity};

#[salsa::input]
#[derive(Debug)]
pub struct File {
    #[returns(ref)]
    pub path: PathBuf,
    pub text: Arc<str>,
    #[default]
    /// A discovered source that could not be read. Only a declaration makes this fatal.
    pub unreadable: bool,
}

#[cfg_attr(feature = "vanilla-cache", derive(Serialize, Deserialize))]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SavedTarget {
    /// True for save_global_event_target_as.
    pub global: bool,
    /// THIS at the save site, unknown when the context cannot be inferred.
    pub scope: crate::scope::ScopeType,
}

pub type SavedTargets = std::collections::BTreeMap<String, Vec<SavedTarget>>;

/// Reference data exported by one project. Inline paths use call spelling.
///
/// ```compile_fail
/// let mut facts = pdx_analysis::Facts::default();
/// facts.ids.entry("technology".into()).or_default()
///     .insert("tech_a".into(), "{ cost = 100 }".to_string());
/// ```
#[cfg_attr(feature = "vanilla-cache", derive(Serialize, Deserialize))]
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Facts {
    /// Files present in this project, including non-script assets.
    pub inventory: crate::FileInventory,
    /// Asset declarations and their outgoing references, without script bodies.
    pub assets: crate::Assets,
    pub localization: Arc<crate::Localization>,
    /// Kind, then ID, then the union of its declared subtypes.
    pub ids: crate::registry::fields::Index,
    /// Optional source metadata supplied by the project loader. No file bodies.
    pub sources: Option<SourceIndex>,
    pub enum_members: std::collections::BTreeMap<String, std::collections::BTreeSet<String>>,
    /// Local and global saves grouped by target name, excluding libraries.
    pub event_targets: SavedTargets,
    /// Target transfers and caller edges, without source paths or script bodies.
    pub target_flow: TargetFlowFacts,
    /// Set name, then names written by script in this project.
    pub values: std::collections::BTreeMap<String, std::collections::BTreeSet<String>>,
    /// Script signatures declared in this project, without bodies or default values.
    pub script_signatures: crate::ScriptSignatures,
    /// Conditional and scope-sensitive checks for script arguments.
    pub script_argument_checks: crate::ScriptArgumentChecks,
    /// Name patterns declared by scripts, including forwarded uses.
    pub script_name_templates: crate::ScriptNameTemplates,
    /// Global scripted variables keyed by name without `@`.
    /// The form is absent when it depends on an unavailable value.
    pub scripted_variables: std::collections::BTreeMap<String, Option<crate::VariableForm>>,
    pub inline_scripts: std::collections::BTreeSet<String>,
}

#[cfg_attr(feature = "vanilla-cache", derive(Serialize, Deserialize))]
#[derive(Debug, Default, PartialEq, Eq)]
pub struct SourceIndex {
    /// Always bound by the loader, never trusted from a cache entry.
    #[cfg_attr(feature = "vanilla-cache", serde(skip))]
    pub root: PathBuf,
    pub hashes: std::collections::BTreeMap<PathBuf, [u8; 32]>,
    // The first key offset of each language run, never the translation text.
    pub(crate) sections: LanguageSections,
    pub declarations: std::collections::BTreeMap<(String, String), Vec<Location>>,
}

pub(crate) type LanguageSections =
    std::collections::BTreeMap<PathBuf, std::collections::BTreeMap<usize, String>>;

/// Export only this project's own declarations and script paths.
pub fn facts(db: &dyn Database, project: Project) -> Facts {
    Facts {
        inventory: project.inventory(db).clone(),
        assets: crate::asset_definitions(db, project).clone(),
        localization: crate::localization::report(db, project).keys.clone(),
        sources: None,
        ids: crate::registry::fields::index(db, project, true).clone(),
        enum_members: crate::registry::enum_members(db, project).clone(),
        event_targets: crate::registry::fields::exported_targets(db, project),
        target_flow: crate::registry::fields::target_flow(db, project),
        values: value_sets(db, project).clone(),
        script_signatures: script_signatures(db, project).clone(),
        script_argument_checks: crate::registry::fields::script_argument_checks(db, project),
        script_name_templates: crate::registry::fields::script_name_templates(db, project),
        scripted_variables: crate::registry::variables::globals(db, project)
            .exported
            .clone(),
        inline_scripts: crate::registry::inline::scripts(db, project)
            .keys()
            .cloned()
            .collect(),
    }
}

/// Optional inline script bodies keyed by their call spelling.
pub type InlineScripts = std::collections::BTreeMap<String, Arc<str>>;

/// Export local script text separately from the project's facts.
pub fn inline_scripts(db: &dyn Database, project: Project) -> InlineScripts {
    crate::registry::inline::scripts(db, project)
        .iter()
        .map(|(name, file)| (name.clone(), file.text(db).clone()))
        .collect()
}

#[salsa::input]
pub struct Project {
    #[returns(ref)]
    pub entry: PathBuf,
    #[default]
    /// An explicit manifest entry is required even when plain inputs exist.
    pub require_entry: bool,
    #[returns(ref)]
    pub files: Vec<File>,
    #[returns(ref)]
    pub rules: Arc<Rules>,
    #[default]
    #[returns(ref)]
    /// All project-relative paths, including files with no text input.
    /// In-memory callers supply this separately and update it on file additions or removals.
    pub inventory: crate::FileInventory,
    #[default]
    #[returns(ref)]
    /// Project-relative paths ignored when updating plain files.
    pub exclude: Vec<PathBuf>,
    #[default]
    #[returns(ref)]
    /// Build directories omitted from both plain and augmented discovery.
    pub outputs: Vec<PathBuf>,
    #[default]
    #[returns(ref)]
    /// Supplying vanilla enables reference checks for a mod.
    pub vanilla: Option<Arc<Facts>>,
    #[default]
    #[returns(ref)]
    /// Fallback bodies for inline scripts absent from this project.
    pub external_scripts: InlineScripts,
    #[default]
    #[returns(ref)]
    /// Paths with multiple distinct dependency bodies and no known load order.
    pub conflicting_scripts: std::collections::BTreeSet<String>,
    #[default]
    #[returns(ref)]
    /// Named libraries augment lookup. They do not enable checks on their own.
    pub dependencies: Vec<(String, Arc<Facts>)>,
    /// Set for the game itself. Supplying vanilla also enables checking.
    #[default]
    pub complete: bool,
    /// An unavailable provider makes absence checks inconclusive.
    #[default]
    pub missing_dependency: bool,
    #[default]
    /// Corpus checks must see all findings, regardless of comments in the input.
    pub ignore_suppressions: bool,
}

impl Project {
    pub(crate) fn is_full(self, db: &dyn Database) -> bool {
        *self.complete(db) || self.vanilla(db).is_some()
    }

    pub(crate) fn checks_references(self, db: &dyn Database) -> bool {
        *self.complete(db) || (self.vanilla(db).is_some() && !*self.missing_dependency(db))
    }

    pub(crate) fn has_file(self, db: &dyn Database, path: &str) -> bool {
        self.inventory(db).contains(path) || self.libraries(db).any(|f| f.inventory.contains(path))
    }

    /// Search vanilla first, then each named dependency.
    pub fn libraries(self, db: &dyn Database) -> impl Iterator<Item = &Facts> + Clone {
        self.vanilla(db)
            .iter()
            .chain(self.dependencies(db).iter().map(|(_, facts)| facts))
            .map(Arc::as_ref)
    }
}

// Parse borrows the input. Keep that revision's text alive with its cached tree.
self_cell::self_cell! {
    struct Parsed {
        owner: Arc<str>,
        #[covariant]
        dependent: Parse,
    }
}

pub(crate) fn is_augmented(path: &std::path::Path) -> bool {
    path.extension().is_some_and(|ext| ext == "pdx")
}

#[cfg(test)]
mod incremental;

#[salsa::tracked(returns(ref), no_eq)]
fn parse_file(db: &dyn Database, file: File) -> Parsed {
    #[cfg(test)]
    if let Some(stale) = incremental::take_stale_parse(file) {
        return stale;
    }
    Parsed::new(file.text(db).clone(), |text| {
        parse_syntax(text, mode(file.path(db)))
    })
}

pub(crate) fn mode(path: &std::path::Path) -> Mode {
    if is_augmented(path) {
        Mode::Augmented
    } else {
        Mode::Plain
    }
}

pub fn parse(db: &dyn Database, file: File) -> &Parse<'_> {
    parse_file(db, file).borrow_dependent()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReferenceFamily {
    Definition,
    /// A literal file name resolved against the project or a library.
    FileName,
    ComplexEnum,
    Localization,
    /// A successful value reader. Its ID and origin cover the name before any `@scope`.
    Value,
    /// A reference built from this scalar argument. The ID is the completed name.
    ScriptedName {
        argument: String,
    },
    /// The call key or an argument needed to keep a constructed setter intact.
    ScriptedSetter {
        spelling: String,
    },
    EventTarget,
    /// A write that must stay unchanged when mutating a reader.
    ValueSetter,
    /// A name used by `@name` or inside inline math, excluding any `@` prefix.
    ScriptedVariable,
    /// An expanded declaration that may share a call argument with a use.
    ScriptedVariableDeclaration,
}

impl ReferenceFamily {
    /// Whether this site writes a name and must stay unchanged when mutating a use.
    pub fn is_declaration(&self) -> bool {
        matches!(
            self,
            Self::ValueSetter | Self::ScriptedSetter { .. } | Self::ScriptedVariableDeclaration
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedReference {
    pub family: ReferenceFamily,
    pub expected: String,
    pub id: String,
    pub origin: crate::Origin,
}

/// Collect successful checks only on demand, without retaining them on every edit.
pub fn resolved_references(db: &dyn Database, project: Project) -> Vec<ResolvedReference> {
    let mut sites = mutation_sites(db, project);
    sites.retain(|site| !site.family.is_declaration());
    sites
}

/// Include declarations so mutation tools can reject edits shared with a writer.
pub fn mutation_sites(db: &dyn Database, project: Project) -> Vec<ResolvedReference> {
    let definitions = crate::definitions(db, project);
    let mut sites =
        crate::registry::fields::mutation_sites(db, project, project.checks_references(db));
    // Editing a declaration also adds the replacement to the enum.
    sites.retain(|site| {
        site.family != ReferenceFamily::ComplexEnum
            || !definitions
                .enum_declarations
                .get(&site.expected)
                .is_some_and(|locations| locations.contains(&site.origin.source))
    });
    sites
}

pub use crate::registry::fields::{
    EventTargetCoverage, ScopeOperand, ScopeSite, TargetFlowFacts, callable_scripts,
    event_target_coverage, known_event_from_count, missing_localization_counts,
    parallel_diagnostics, scope_sites, script_inference_coverage, script_signatures,
    script_verification_coverage, value_sets, vanilla_scripted_variable_uses, vanilla_target_uses,
    vanilla_template_calls,
};

/// Project findings after grouping and applying next-line comments.
#[derive(Debug, PartialEq, Eq)]
pub struct DiagnosticReport {
    /// Findings to publish, including warnings about suppression comments.
    pub diagnostics: Vec<Diagnostic>,
    /// Number of findings removed, counting each match on a line.
    pub suppressed: usize,
}

/// Findings used by the editor and the build gate.
pub fn diagnostics(db: &dyn Database, project: Project) -> &Vec<Diagnostic> {
    &diagnostic_report(db, project).diagnostics
}

/// Collect the project findings and suppression count for the same revision.
#[salsa::tracked(returns(ref))]
pub fn diagnostic_report(db: &dyn Database, project: Project) -> DiagnosticReport {
    let files = project.files(db);
    let entry = project.entry(db);
    let mut results = crate::registry::definition_diagnostics(db, project);
    if (*project.require_entry(db)
        || (project.inventory(db).file_paths().len() == 0
            && files.iter().all(|file| is_augmented(file.path(db)))))
        && !files.iter().any(|file| file.path(db) == entry)
    {
        results.insert(
            0,
            Diagnostic {
                code: Code::MissingEntry,
                severity: Severity::Error,
                location: Location {
                    path: entry.clone(),
                    range: 0..0,
                },
                arguments: Vec::new(),
                scope_source: None,
                related: Vec::new(),
            },
        );
    }
    crate::registry::fields::diagnostics(db, project, project.checks_references(db), &mut results);
    let localization = crate::localization::report(db, project);
    if project.is_full(db) {
        results.extend_from_slice(&localization.conflicts);
    }
    results.extend_from_slice(&localization.inline_diagnostics);
    if project.checks_references(db) {
        crate::localization::check_inline_references(db, project, &mut results);
    }
    for &file in files {
        let path = file.path(db);
        if pdx_localization::is_localization(path) {
            results.extend_from_slice(localization_diagnostics(db, file));
        }
    }
    let mut diagnostics = crate::registry::inline::group(results);
    let suppressed = if *project.ignore_suppressions(db) {
        0
    } else {
        crate::suppression::apply(db, project, &mut diagnostics)
    };
    DiagnosticReport {
        diagnostics,
        suppressed,
    }
}

#[salsa::tracked(returns(ref))]
pub(crate) fn localization_diagnostics(db: &dyn Database, file: File) -> Vec<Diagnostic> {
    let path = file.path(db);
    pdx_localization::read(path, file.text(db))
        .diagnostics
        .into_iter()
        .map(|(problem, range)| Diagnostic {
            code: problem.into(),
            severity: if problem == pdx_localization::Problem::MultipleLanguages {
                Severity::Warning
            } else {
                Severity::Error
            },
            location: Location {
                path: path.clone(),
                range,
            },
            arguments: vec![],
            scope_source: None,
            related: vec![],
        })
        .collect()
}

/// A plan borrowed from the same database revision as its diagnostics.
pub struct CheckedMod<'db> {
    output: OutputPlan<'db>,
}

/// Disjoint project-relative destinations for generated scripts and byte copies.
pub struct OutputPlan<'db> {
    /// Declarations to render as plain script.
    pub generated: &'db crate::GeneratedFiles,
    /// Generated translations and their corresponding script edits.
    pub localization: &'db crate::LocalizationOutput,
    /// Event reference scalars to replace with their explicit game IDs.
    pub event_ids: std::collections::HashMap<Location, String>,
    /// Source blocks that supply script to trigger or effect parameters.
    pub script_blocks: std::collections::HashSet<Location>,
    /// Project files to copy at the same relative paths.
    pub copies: &'db crate::FileInventory,
}

impl CheckedMod<'_> {
    pub fn output(&self) -> &OutputPlan<'_> {
        &self.output
    }
}

/// Warnings allow rendering. Call [diagnostics] for the full report.
pub fn checked_mod(db: &dyn Database, project: Project) -> Option<CheckedMod<'_>> {
    if diagnostics(db, project)
        .iter()
        .any(|d| d.severity == Severity::Error)
    {
        return None;
    }
    Some(CheckedMod {
        output: OutputPlan {
            generated: &crate::definitions(db, project).output,
            localization: &crate::localization::report(db, project).output,
            event_ids: crate::registry::fields::event_replacements(db, project),
            script_blocks: crate::registry::fields::script_blocks(db, project),
            copies: project.inventory(db),
        },
    })
}

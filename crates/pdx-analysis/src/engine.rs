use std::{path::PathBuf, sync::Arc};

use pdx_rules::Rules;
use pdxscript::script::{Mode, Parse, parse_syntax};
use salsa::Database;

use crate::{Code, Diagnostic, Location, Severity};

#[salsa::input]
pub struct File {
    #[returns(ref)]
    pub path: PathBuf,
    pub text: Arc<str>,
}

/// Reference data exported by one project. Inline paths use call spelling.
///
/// ```compile_fail
/// let mut facts = pdx_analysis::Facts::default();
/// facts.ids.entry("technology".into()).or_default()
///     .insert("tech_a".into(), "{ cost = 100 }".to_string());
/// ```
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Facts {
    /// Kind, then ID, then the union of its declared subtypes.
    pub ids: crate::registry::fields::Index,
    pub enum_members: std::collections::BTreeMap<String, std::collections::BTreeSet<String>>,
    /// Set name, then names written by script in this project.
    pub values: std::collections::BTreeMap<String, std::collections::BTreeSet<String>>,
    pub inline_scripts: std::collections::BTreeSet<String>,
}

/// Export only this project's own declarations and script paths.
pub fn facts(db: &dyn Database, project: Project) -> Facts {
    Facts {
        ids: crate::registry::fields::index(
            project.rules(db),
            crate::definitions(db, project),
            true,
        ),
        enum_members: crate::definitions(db, project).enum_members.clone(),
        values: value_sets(db, project).clone(),
        inline_scripts: crate::registry::inline::scripts(db, project)
            .into_keys()
            .collect(),
    }
}

#[salsa::input]
pub struct Project {
    #[returns(ref)]
    pub entry: PathBuf,
    #[returns(ref)]
    pub files: Vec<File>,
    #[returns(ref)]
    pub rules: Arc<Rules>,
    #[default]
    #[returns(ref)]
    /// Supplying vanilla enables reference checks for a mod.
    pub vanilla: Option<Arc<Facts>>,
    #[default]
    #[returns(ref)]
    /// Named libraries augment lookup. They do not enable checks on their own.
    pub dependencies: Vec<(String, Arc<Facts>)>,
    /// Set for the game itself. Supplying vanilla also enables checking.
    #[default]
    pub complete: bool,
}

impl Project {
    fn checks_references(self, db: &dyn Database) -> bool {
        *self.complete(db) || self.vanilla(db).is_some()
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
    ComplexEnum,
    /// A successful value reader. Its ID and origin cover the name before any `@scope`.
    Value,
    /// A write that must stay unchanged when mutating a reader.
    ValueSetter,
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
    sites.retain(|site| site.family != ReferenceFamily::ValueSetter);
    sites
}

/// Include setters so mutation tools can reject edits shared with a writer.
pub fn mutation_sites(db: &dyn Database, project: Project) -> Vec<ResolvedReference> {
    let mut sites = Vec::new();
    let definitions = crate::definitions(db, project);
    crate::registry::fields::check(
        definitions,
        project.rules(db),
        project.checks_references(db),
        project.libraries(db).collect(),
        &mut Vec::new(),
        Some(&mut sites),
    );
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

/// Local names written by matched value_set rules, without library names.
pub fn value_sets(
    db: &dyn Database,
    project: Project,
) -> &std::collections::BTreeMap<String, std::collections::BTreeSet<String>> {
    &field_analysis(db, project, true).values
}

#[derive(Debug, PartialEq, Eq)]
struct FieldAnalysis {
    diagnostics: Vec<Diagnostic>,
    values: std::collections::BTreeMap<String, std::collections::BTreeSet<String>>,
}

// Diagnostics and exports must use the same winning rule alternatives.
// A library may be exported even when it is not checked as a complete project.
#[salsa::tracked(returns(ref))]
fn field_analysis(db: &dyn Database, project: Project, complete: bool) -> FieldAnalysis {
    let mut diagnostics = Vec::new();
    let values = crate::registry::fields::check(
        crate::definitions(db, project),
        project.rules(db),
        complete,
        project.libraries(db).collect(),
        &mut diagnostics,
        None,
    );
    FieldAnalysis {
        diagnostics,
        values,
    }
}

#[salsa::tracked(returns(ref))]
pub fn diagnostics(db: &dyn Database, project: Project) -> Vec<Diagnostic> {
    let files = project.files(db);
    let entry = project.entry(db);
    if (files.is_empty() || files.iter().any(|file| is_augmented(file.path(db))))
        && !files.iter().any(|file| file.path(db) == entry)
    {
        return vec![Diagnostic {
            code: Code::MissingEntry,
            severity: Severity::Error,
            location: Location {
                path: entry.clone(),
                range: 0..0,
            },
            arguments: Vec::new(),
            related: Vec::new(),
        }];
    }
    let definitions = crate::definitions(db, project);
    let mut results = definitions.diagnostics.clone();
    results
        .extend_from_slice(&field_analysis(db, project, project.checks_references(db)).diagnostics);
    for &file in files {
        let path = file.path(db);
        if pdx_localization::is_localization(path) {
            results.extend_from_slice(localization_diagnostics(db, file));
        }
    }
    crate::registry::inline::group(results)
}

#[salsa::tracked(returns(ref))]
fn localization_diagnostics(db: &dyn Database, file: File) -> Vec<Diagnostic> {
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
            related: vec![],
        })
        .collect()
}

/// A plan borrowed from the same database revision as its diagnostics.
pub struct CheckedMod<'db> {
    output: &'db crate::OutputPlan,
}

impl CheckedMod<'_> {
    pub fn output(&self) -> &crate::OutputPlan {
        self.output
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
        output: &crate::definitions(db, project).output,
    })
}

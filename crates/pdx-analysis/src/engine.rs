use std::{path::PathBuf, sync::Arc};

use pdx_rules::Rules;
use pdxscript::script::{Mode, Parse, parse_syntax};
use salsa::Database;

use crate::{Code, Diagnostic, Location, Severity, tree_diagnostics};

#[salsa::input]
pub struct File {
    #[returns(ref)]
    pub path: PathBuf,
    pub text: Arc<str>,
}

#[salsa::input]
pub struct Project {
    #[returns(ref)]
    pub entry: PathBuf,
    #[returns(ref)]
    pub files: Vec<File>,
    #[returns(ref)]
    pub rules: Arc<Rules>,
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
    let mode = if is_augmented(file.path(db)) {
        Mode::Augmented
    } else {
        Mode::Plain
    };
    Parsed::new(file.text(db).clone(), |text| parse_syntax(text, mode))
}

pub fn parse(db: &dyn Database, file: File) -> &Parse<'_> {
    parse_file(db, file).borrow_dependent()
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
    let mut results: Vec<_> = files
        .iter()
        .flat_map(|&file| tree_diagnostics(file.path(db), parse(db, file)))
        .collect();
    let definitions = crate::definitions(db, project);
    results.extend(definitions.diagnostics.iter().cloned());
    crate::registry::fields::check(definitions, project.rules(db), &mut results);
    results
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

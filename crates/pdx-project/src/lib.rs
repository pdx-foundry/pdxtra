//! Discover a project on disk and supply its entry to the in-memory engine.
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};
use std::{fs, sync::Arc};

use pdx_analysis::{Database, File, Project};
use pdx_rules::Rules;

/// Search from the start directory, including ancestors of a relative path.
pub fn discover(start: &Path) -> io::Result<PathBuf> {
    for dir in fs::canonicalize(start)?.ancestors() {
        for marker in ["pdx.toml", "descriptor.mod"] {
            match fs::metadata(dir.join(marker)) {
                Ok(meta) if meta.is_file() => return Ok(dir.to_owned()),
                Ok(_) => {}
                Err(error) if error.kind() == ErrorKind::NotFound => {}
                Err(error) => return Err(error),
            }
        }
    }
    Err(io::Error::new(
        ErrorKind::NotFound,
        "no pdx.toml or descriptor.mod in project ancestors",
    ))
}

/// Missing entries are reported by the diagnostics query. Propagate other I/O errors.
pub fn load(db: &Database, start: &Path, rules: Arc<Rules>) -> io::Result<Project> {
    load_root(db, &discover(start)?, rules)
}

/// Load the entry at an already discovered project root.
pub fn load_root(db: &Database, root: &Path, rules: Arc<Rules>) -> io::Result<Project> {
    let entry = root.join("src/mod.pdx");
    let files = match fs::read_to_string(&entry) {
        Ok(text) => vec![File::new(db, entry.clone(), text.into())],
        Err(error) if error.kind() == ErrorKind::NotFound => Vec::new(),
        Err(error) => return Err(error),
    };
    Ok(Project::new(db, entry, files, rules))
}

mod rules;
pub use rules::{RuleError, Selection, select_rules};

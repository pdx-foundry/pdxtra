//! Discover a project on disk and supply its files to the in-memory engine.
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

/// Load the entry and plain files at an already discovered project root.
pub fn load_root(db: &Database, root: &Path, rules: Arc<Rules>) -> io::Result<Project> {
    load_root_with_output(db, root, rules, None)
}

/// Load a project, excluding an optional custom build destination from plain files.
pub fn load_root_with_output(
    db: &Database,
    root: &Path,
    rules: Arc<Rules>,
    output: Option<&Path>,
) -> io::Result<Project> {
    let entry = root.join("src").join("mod.pdx");
    let mut files = match fs::read_to_string(&entry) {
        Ok(text) => vec![File::new(db, entry.clone(), text.into())],
        Err(error) if error.kind() == ErrorKind::NotFound => Vec::new(),
        Err(error) => return Err(error),
    };
    let output = match output.map(fs::canonicalize).transpose() {
        Ok(path) => path,
        Err(error) if error.kind() == ErrorKind::NotFound => None,
        Err(error) => return Err(error),
    };
    let mut paths = Vec::new();
    collect_plain(root, Path::new(""), &rules, output.as_deref(), &mut paths)?;
    paths.sort();
    for path in paths {
        let text = String::from_utf8(fs::read(root.join(&path))?).map_err(|error| {
            io::Error::new(
                ErrorKind::InvalidData,
                format!("{}: {}", path.display(), error.utf8_error()),
            )
        })?;
        files.push(File::new(db, path, text.into()));
    }
    Ok(Project::new(db, entry, files, rules))
}

fn collect_plain(
    root: &Path,
    dir: &Path,
    rules: &Rules,
    output: Option<&Path>,
    files: &mut Vec<PathBuf>,
) -> io::Result<()> {
    let script_dirs = ["common/inline_scripts", "common/scripted_variables"];
    for entry in fs::read_dir(root.join(dir))? {
        let entry = entry?;
        let name = entry.file_name();
        let path = dir.join(&name);
        let ty = entry.file_type()?;
        if ty.is_dir() {
            if name.to_string_lossy().starts_with('.')
                || path == Path::new("src")
                || path == Path::new("out")
                || output.is_some_and(|out| entry.path() == out)
            {
                continue;
            }
            if path.starts_with("localisation")
                || script_dirs
                    .iter()
                    .any(|dir| path.starts_with(dir) || Path::new(dir).starts_with(&path))
                || rules
                    .kinds
                    .values()
                    .flat_map(|kind| &kind.paths)
                    .any(|base| path.starts_with(base) || Path::new(base).starts_with(&path))
            {
                collect_plain(root, &path, rules, output, files)?;
            }
        } else if ty.is_file()
            && path.extension().is_none_or(|ext| ext != "pdx")
            && (pdx_localization::is_localization(&path)
                || (script_dirs.iter().any(|dir| path.starts_with(dir))
                    && path
                        .extension()
                        .is_some_and(|ext| ext.eq_ignore_ascii_case("txt")))
                || rules
                    .kinds
                    .values()
                    .any(|kind| !kind.paths.is_empty() && kind.matches_path(&path)))
        {
            files.push(path);
        }
    }
    Ok(())
}

mod rules;
pub use rules::{RuleError, Selection, select_rules};

//! Discover a project on disk and supply its files to the in-memory engine.
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};
use std::{fs, sync::Arc};

use pdx_analysis::{Database, File, FileInventory, Project, is_asset_path};
use pdx_rules::Rules;

mod dependencies;
pub use dependencies::Providers;
mod installation;
pub use installation::{Installation, Vanilla};

/// Stellaris script roots shared by full analysis and the corpus runner.
const SCRIPT_DIRS: &[&str] = &[
    "common",
    "events",
    "flags",
    "map",
    "prescripted_countries",
    "unchecked_defines",
];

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
    load_root_with_output(db, root, rules, None, None)
}

/// Load a project, excluding an optional build destination from plain files.
/// Vanilla enables all script roots, reference checks and fallback inline bodies.
/// Without it, load the reduced set of files selected by the rules.
pub fn load_root_with_output(
    db: &Database,
    root: &Path,
    rules: Arc<Rules>,
    output: Option<&Path>,
    providers: Option<Providers>,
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
    let paths = Inputs {
        rules: &rules,
        full: providers.is_some(),
    }
    .paths(root, output.as_deref())?;
    files.extend(plain_files(db, root, paths.scripts)?);
    let mut builder = Project::builder(entry, files, rules).inventory(paths.inventory);
    if let Some(Providers {
        vanilla,
        dependencies,
        conflicting_scripts,
        missing,
    }) = providers
    {
        builder = builder
            .dependencies(dependencies)
            .conflicting_scripts(conflicting_scripts)
            .missing_dependency(missing)
            .vanilla(Some(vanilla.facts))
            .external_scripts(vanilla.scripts);
    }
    Ok(builder.new(db))
}

#[derive(Clone, Copy)]
struct Inputs<'a> {
    rules: &'a Rules,
    full: bool,
}

/// One directory walk supplies both file existence and the subset to parse.
#[derive(Default)]
pub struct ProjectPaths {
    /// All regular files outside source, hidden and output directories.
    pub inventory: FileInventory,
    /// Relative script and localization paths in load order.
    pub scripts: Vec<PathBuf>,
}

/// Discover full analysis inputs, excluding the canonical build destination.
pub fn project_paths(
    root: &Path,
    rules: &Rules,
    output: Option<&Path>,
) -> io::Result<ProjectPaths> {
    Inputs { rules, full: true }.paths(root, output)
}

impl Inputs<'_> {
    fn paths(self, root: &Path, output: Option<&Path>) -> io::Result<ProjectPaths> {
        let mut paths = ProjectPaths::default();
        collect_plain(root, Path::new(""), self, output, &mut paths)?;
        paths.scripts.sort();
        Ok(paths)
    }

    fn script_dirs(self) -> &'static [&'static str] {
        // Enum members and global names can come from files with no registry kind.
        if self.full {
            SCRIPT_DIRS
        } else {
            &["common/inline_scripts", "common/scripted_variables"]
        }
    }

    fn reads(self, path: &Path) -> bool {
        if is_asset_path(path) {
            let Some(ext) = path.extension() else {
                return false;
            };
            if ["gfx", "asset", "gui"]
                .iter()
                .any(|script| ext.eq_ignore_ascii_case(script))
            {
                return true;
            }
            // A broad path rule must never open textures, meshes or audio.
            if !ext.eq_ignore_ascii_case("txt") {
                return false;
            }
        }
        path.extension().is_none_or(|ext| ext != "pdx")
            && (pdx_localization::is_localization(path)
                || (self.script_dirs().iter().any(|dir| path.starts_with(dir))
                    && path
                        .extension()
                        .is_some_and(|ext| ext.eq_ignore_ascii_case("txt")))
                || self
                    .rules
                    .kinds
                    .values()
                    .any(|kind| !kind.paths.is_empty() && kind.matches_path(path)))
    }
}

fn plain_files(db: &Database, root: &Path, paths: Vec<PathBuf>) -> io::Result<Vec<File>> {
    let mut files = Vec::with_capacity(paths.len());
    for path in paths {
        let text = String::from_utf8(fs::read(root.join(&path))?).map_err(|error| {
            io::Error::new(
                ErrorKind::InvalidData,
                format!("{}: {}", path.display(), error.utf8_error()),
            )
        })?;
        files.push(File::new(db, path, text.into()));
    }
    Ok(files)
}

fn collect_plain(
    root: &Path,
    dir: &Path,
    inputs: Inputs<'_>,
    output: Option<&Path>,
    paths: &mut ProjectPaths,
) -> io::Result<()> {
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
            collect_plain(root, &path, inputs, output, paths)?;
        } else if ty.is_file() {
            paths.inventory.insert(&path);
            if inputs.reads(&path) {
                paths.scripts.push(path);
            }
        }
    }
    Ok(())
}

mod rules;
pub use rules::{ConfigDiagnostic, RulePin, Selection, rule_pin, select_rules};

mod check;
pub use check::{CheckMode, LoadError, LoadEvent, load_check};

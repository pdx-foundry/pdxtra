//! Discover a project on disk and supply its files to the in-memory engine.
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};
use std::{fs, sync::Arc};

use pdx_analysis::{Database, File, FileInventory, Project, is_asset_path, output_path_key};
use pdx_rules::Rules;

mod destination;
pub use destination::{BuildRecord, clean_destinations, record_path, resolve_destination};
mod command_code;
pub use command_code::CommandCode;
mod dependencies;
pub use dependencies::Providers;
mod installation;
pub use installation::{Installation, Vanilla, provider_source};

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

/// Load the augmented and plain files at an already discovered project root.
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
    let layout = rules::layout(root)?;
    let outputs = destination::discover(root, &layout, output)?;
    load_sources(db, root, rules, outputs.directories, providers, &layout)
}

fn load_sources(
    db: &Database,
    root: &Path,
    rules: Arc<Rules>,
    outputs: Vec<PathBuf>,
    providers: Option<Providers>,
    layout: &rules::Layout,
) -> io::Result<Project> {
    let root = std::path::absolute(root)?;
    let entry = layout.entry_path();
    let paths = Inputs {
        rules: &rules,
        full: providers.is_some(),
        source: entry.parent(),
        exclude: &layout.exclude,
        outputs: &outputs,
    }
    .paths(&root, None)?;
    let files = read_files(db, &root, entry, paths.scripts)?;
    let mut builder = Project::builder(root.join(entry), files, rules)
        .require_entry(layout.entry.is_some())
        .exclude(layout.exclude.clone())
        .outputs(outputs)
        .inventory(paths.inventory);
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
    source: Option<&'a Path>,
    exclude: &'a [PathBuf],
    outputs: &'a [PathBuf],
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
    Inputs {
        rules,
        full: true,
        source: None,
        exclude: &[],
        outputs: &[],
    }
    .paths(root, output)
}

impl Inputs<'_> {
    fn includes(self, path: &Path) -> bool {
        let selected = if self.augmented(path) {
            !self.in_output(path)
        } else {
            self.plain(path)
        };
        selected && !path.ancestors().skip(1).any(excluded_dir)
    }

    fn paths(self, root: &Path, output: Option<&Path>) -> io::Result<ProjectPaths> {
        let mut paths = ProjectPaths::default();
        collect_files(root, Path::new(""), self, output, &mut paths, &mut |_| {
            Ok(())
        })?;
        paths.scripts.sort_by(|a, b| file_order(a, b));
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

    fn augmented(self, path: &Path) -> bool {
        self.source.is_some_and(|dir| path.starts_with(dir))
            && path.extension().is_some_and(|ext| ext == "pdx")
    }

    fn visits(self, dir: &Path) -> bool {
        let contains_sources = self
            .source
            .is_some_and(|source| source.starts_with(dir) || dir.starts_with(source));
        !excluded_dir(dir) && ((contains_sources && !self.in_output(dir)) || self.plain(dir))
    }

    // A new entry can sit under an old build. Follow its source tree only.
    fn in_output(self, path: &Path) -> bool {
        let key = output_path_key(path);
        self.outputs.iter().any(|dir| {
            key.starts_with(dir)
                && !self
                    .source
                    .is_some_and(|source| output_path_key(source).starts_with(dir))
        })
    }

    fn plain(self, path: &Path) -> bool {
        // With a root-level entry, the project root also holds the plain mod.
        let Some(source) = self.source else {
            return !path.starts_with("src");
        };
        let path = output_path_key(path);
        !self.outputs.iter().any(|dir| path.starts_with(dir))
            && (source.as_os_str().is_empty() || !path.starts_with(output_path_key(source)))
            && path != Path::new("pdx.toml")
            && !matches!(
                path.file_name().and_then(|s| s.to_str()),
                Some(".git" | ".gitignore" | ".gitattributes" | ".gitmodules" | ".hgignore")
            )
            && !self
                .exclude
                .iter()
                .any(|excluded| path.starts_with(excluded))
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

// Augmented sources precede plain files in both initial and incremental loads.
fn file_order(a: &Path, b: &Path) -> std::cmp::Ordering {
    let plain = |path: &Path| path.extension().is_none_or(|ext| ext != "pdx");
    (plain(a), a).cmp(&(plain(b), b))
}

fn read_files(
    db: &Database,
    root: &Path,
    entry: &Path,
    paths: Vec<PathBuf>,
) -> io::Result<Vec<File>> {
    let mut files = Vec::with_capacity(paths.len());
    for relative in paths {
        let absolute = root.join(&relative);
        let augmented = relative.extension().is_some_and(|ext| ext == "pdx");
        match fs::read_to_string(&absolute) {
            Ok(text) => {
                let path = if augmented { absolute } else { relative };
                files.push(File::new(db, path, text.into()));
            }
            Err(_) if augmented && relative != entry => {
                // A draft must not prevent an unrelated source from building.
                files.push(File::builder(absolute, "".into()).unreadable(true).new(db));
            }
            Err(error) => {
                return Err(io::Error::new(
                    error.kind(),
                    format!("{}: {error}", relative.display()),
                ));
            }
        }
    }
    Ok(files)
}

fn excluded_dir(dir: &Path) -> bool {
    dir.as_os_str().eq_ignore_ascii_case("out")
        || dir
            .file_name()
            .is_some_and(|name| name.to_string_lossy().starts_with('.'))
}

/// A directory notification can stand for all the files added inside it.
pub fn is_input_directory(root: &Path, relative: &Path) -> bool {
    !relative.ancestors().any(excluded_dir) && root.join(relative).is_dir()
}

fn collect_files(
    root: &Path,
    dir: &Path,
    inputs: Inputs<'_>,
    output: Option<&Path>,
    paths: &mut ProjectPaths,
    visit: &mut impl FnMut(&Path) -> io::Result<()>,
) -> io::Result<()> {
    let absolute = root.join(dir);
    visit(&absolute)?;
    for entry in fs::read_dir(absolute)? {
        let entry = entry?;
        let name = entry.file_name();
        let path = dir.join(&name);
        let ty = entry.file_type()?;
        // Follow directory links only along the explicit path to the entry.
        // Each step consumes a component, so links below it cannot start a cycle.
        let source_link = ty.is_symlink()
            && inputs
                .source
                .is_some_and(|source| source.starts_with(&path))
            && entry.path().is_dir();
        if ty.is_dir() || source_link {
            if !inputs.visits(&path) || output.is_some_and(|out| entry.path() == out) {
                continue;
            }
            collect_files(root, &path, inputs, output, paths, visit)?;
        } else if inputs.augmented(&path)
            && (ty.is_file() || (ty.is_symlink() && entry.path().is_file()))
        {
            paths.scripts.push(path);
        } else if ty.is_file() && inputs.plain(&path) {
            if inputs.source.is_some() {
                paths.inventory.insert_native(&path);
            } else {
                paths.inventory.insert(&path);
            }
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
pub use check::{
    CheckLoader, CheckMode, LoadError, LoadEvent, PreparedCheck, load_check, watch_files,
};

fn project_inputs<'a>(db: &'a Database, project: Project, root: &Path) -> Inputs<'a> {
    Inputs {
        rules: project.rules(db),
        full: project.vanilla(db).is_some(),
        source: project
            .entry(db)
            .strip_prefix(root)
            .ok()
            .and_then(Path::parent),
        exclude: project.exclude(db),
        outputs: project.outputs(db),
    }
}

/// Whether changing this path can change a parsed project source.
pub fn is_source_path(db: &Database, project: Project, root: &Path, relative: &Path) -> bool {
    let inputs = project_inputs(db, project, root);
    inputs.includes(relative) && (inputs.augmented(relative) || inputs.reads(relative))
}

/// Apply one local file change using the same path rules as initial discovery.
/// Augmented files have absolute paths. Plain files have project-relative paths.
/// A failed disk read removes stale text from analysis and returns the error.
pub fn update_file(
    db: &mut Database,
    project: Project,
    root: &Path,
    relative: &Path,
    overlay: Option<Arc<str>>,
) -> io::Result<()> {
    use pdx_analysis::Setter;
    let absolute = root.join(relative);
    let inputs = project_inputs(db, project, root);
    let augmented = inputs.augmented(relative);
    if !inputs.includes(relative) {
        return Ok(());
    }
    let present = if overlay.is_some() {
        Ok(true)
    } else {
        match fs::metadata(&absolute) {
            Ok(metadata) => Ok(metadata.is_file()),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(false),
            Err(error) => Err(error),
        }
    };
    let reads = augmented || inputs.reads(relative);
    if !augmented && let Ok(present) = present {
        let inventory = project.inventory(db);
        let exists = inventory.file_paths().any(|p| p == relative);
        if exists != present {
            let mut updated = FileInventory::default();
            for path in inventory.file_paths().filter(|p| *p != relative) {
                updated.insert_native(path);
            }
            if present {
                updated.insert_native(relative);
            }
            project.set_inventory(db).to(updated);
        }
    }
    if !reads {
        return present.map(|_| ());
    }
    let text = match (overlay, present) {
        (Some(text), _) => Ok(Some(text)),
        (None, Ok(false)) => Ok(None),
        (None, Ok(true)) => fs::read_to_string(&absolute).map(|text| Some(text.into())),
        (None, Err(error)) => Err(error),
    };
    let path = if augmented {
        absolute
    } else {
        relative.to_owned()
    };
    let (text, unreadable, result) = match text {
        Ok(text) => (text, false, Ok(())),
        Err(_) if augmented && path != *project.entry(db) => (Some("".into()), true, Ok(())),
        Err(error) => (None, false, Err(error)),
    };
    let files = project.files(db);
    match (files.iter().position(|f| f.path(db) == &path), text) {
        (Some(i), Some(text)) => {
            let file = files[i];
            if *file.unreadable(db) != unreadable {
                file.set_unreadable(db).to(unreadable);
            }
            if file.text(db) != &text {
                file.set_text(db).to(text);
            }
        }
        (None, Some(text)) => {
            let mut files = files.clone();
            let index = files.partition_point(|f| file_order(f.path(db), &path).is_lt());
            files.insert(
                index,
                File::builder(path, text).unreadable(unreadable).new(db),
            );
            project.set_files(db).to(files);
        }
        (Some(i), None) => {
            let mut files = files.clone();
            files.remove(i);
            project.set_files(db).to(files);
        }
        _ => {}
    }
    result
}

use crate::{ConfigDiagnostic, Selection, rules::Layout};
use pdx_analysis::output_path_key;
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs, io,
    path::{Component, Path, PathBuf},
    time::SystemTime,
};

/// Ownership of one canonical build destination in .pdx/builds.
#[derive(Serialize, Deserialize)]
pub struct BuildRecord {
    pub version: u32,
    pub destination: PathBuf,
    pub build_id: String,
    pub time: SystemTime,
    pub files: BTreeMap<PathBuf, String>,
}

pub(crate) struct Outputs {
    pub destination: PathBuf,
    pub previous: Option<PathBuf>,
    pub directories: Vec<PathBuf>,
}

// Resolve links before interpreting "..", including after a missing component.
fn resolve(path: &Path) -> io::Result<PathBuf> {
    let absolute = std::path::absolute(path)?;
    let mut parent = absolute.as_path();
    while !parent.try_exists()? {
        parent = parent
            .parent()
            .ok_or_else(|| io::Error::other("invalid destination"))?;
    }
    let mut resolved = parent.canonicalize()?;
    for part in absolute.strip_prefix(parent).unwrap().components() {
        if part == Component::ParentDir {
            resolved.pop();
        } else {
            resolved.push(part);
            if resolved.try_exists()? || resolved.is_symlink() {
                resolved = resolved.canonicalize()?;
            }
        }
    }
    Ok(resolved)
}

/// Canonical output path, allowing absent directories but never a final link.
pub fn resolve_destination(path: &Path) -> io::Result<PathBuf> {
    let mut parts = path.components();
    if let Some(Component::Normal(name)) = parts.next_back() {
        let parent = parts.as_path();
        let candidate = resolve(if parent.as_os_str().is_empty() {
            Path::new(".")
        } else {
            parent
        })?
        .join(name);
        if candidate.is_symlink() {
            return Err(io::Error::other(format!(
                "{} is a symbolic link",
                candidate.display()
            )));
        }
    }
    resolve(path)
}

pub(crate) fn discover(root: &Path, layout: &Layout, option: Option<&Path>) -> io::Result<Outputs> {
    let root = root.canonicalize()?;
    let configured = root.join(
        layout
            .out_dir
            .as_ref()
            .map_or(Path::new("out"), |(dir, _)| dir),
    );
    let destination = resolve_destination(option.unwrap_or(&configured))?;
    let source = output_path_key(layout.source());
    let mut directories = Vec::new();
    let mut exclude = |dir: &Path| {
        if let Ok(relative) = dir.strip_prefix(&root)
            && !relative.as_os_str().is_empty()
        {
            let key = output_path_key(relative);
            // An override or a change of entry can turn a former output into source.
            if source.as_os_str().is_empty()
                || !(source.starts_with(&key) || key.starts_with(&source))
            {
                directories.push(key);
            }
        }
    };
    exclude(&destination);
    if option.is_some()
        && let Ok(dir) = resolve(&configured)
    {
        exclude(&dir);
    }
    let mut latest = None;
    let records = root.join(".pdx/builds");
    match fs::read_dir(records) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
        Ok(entries) => {
            for entry in entries {
                let entry = entry?;
                let path = entry.path();
                if path.extension().is_none_or(|ext| ext != "json") || !entry.file_type()?.is_file()
                {
                    continue;
                }
                let Ok(record) = serde_json::from_slice::<BuildRecord>(&fs::read(&path)?) else {
                    continue;
                };
                if record.version != 1 || record_path(&root, &record.destination) != path {
                    continue;
                }
                exclude(&record.destination);
                latest = latest.max(Some((record.time, record.destination)));
            }
        }
    }
    let previous = latest
        .map(|(_, dir)| dir)
        .filter(|dir| dir != &destination && dir.is_dir());
    Ok(Outputs {
        destination,
        previous,
        directories,
    })
}

pub fn record_path(root: &Path, destination: &Path) -> PathBuf {
    let id = blake3::hash(destination.as_os_str().as_encoded_bytes());
    root.join(".pdx/builds").join(format!("{id}.json"))
}

fn protect(destination: &Path, input: &Path) -> io::Result<()> {
    let input = resolve(input)?;
    let dest = output_path_key(destination);
    let protected = output_path_key(&input);
    if dest.starts_with(&protected) || protected.starts_with(dest) {
        return Err(io::Error::other(format!(
            "Build directory {} overlaps {}",
            destination.display(),
            input.display()
        )));
    }
    Ok(())
}

// Check before analysis can write a cache. Never descend through a link.
fn check_directories(dir: &Path) -> io::Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        if kind.is_symlink() && entry.path().is_dir() {
            return Err(io::Error::other(format!(
                "Symbolic link in build directory: {}",
                entry.path().display()
            )));
        }
        if kind.is_dir() {
            check_directories(&entry.path())?;
        }
    }
    Ok(())
}

fn check_inputs(root: &Path, selection: &Selection, destination: &Path) -> io::Result<()> {
    let source = selection.layout.source();
    // Root-level entries share the plain tree. Discovery prunes all outputs there.
    if !source.as_os_str().is_empty() {
        protect(destination, &root.join(source))?;
    }
    protect(destination, &root.join(".pdx"))?;
    if let Some(home) = std::env::home_dir() {
        protect(destination, &home.join(".pdx"))?;
    }
    let game = crate::installation::game_path().map_err(io::Error::other)?;
    protect(destination, &game)?;
    let libraries = std::cell::LazyCell::new(|| crate::dependencies::steam_libraries(&game));
    for dep in &selection.dependencies {
        for path in dep.candidates(root, &libraries) {
            protect(destination, &path)?;
        }
    }
    Ok(())
}

pub(crate) fn checked(
    root: &Path,
    selection: &Selection,
    option: Option<&Path>,
) -> Result<Outputs, ConfigDiagnostic> {
    discover(root, &selection.layout, option)
        .and_then(|outputs| {
            check_inputs(root, selection, &outputs.destination)?;
            if outputs.destination.try_exists()? {
                if !outputs.destination.is_dir() {
                    return Err(io::Error::other(format!(
                        "Expected a build directory at {}",
                        outputs.destination.display()
                    )));
                }
                check_directories(&outputs.destination)?;
            }
            Ok(outputs)
        })
        .map_err(|err| {
            let mut diagnostic = ConfigDiagnostic {
                code: "invalid-project",
                warning: false,
                missing_rule_revision: None,
                path: root.join("pdx.toml"),
                range: 0..0,
                line: 1,
                message: err.to_string(),
            };
            if option.is_none()
                && let Some((_, location)) = &selection.layout.out_dir
            {
                diagnostic.range = location.range.clone();
                diagnostic.line = location.line;
            }
            diagnostic
        })
}

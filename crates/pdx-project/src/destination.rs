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

fn configured_path(root: &Path, layout: &Layout) -> PathBuf {
    root.join(
        layout
            .out_dir
            .as_ref()
            .map_or(Path::new("out"), |setting| &setting.path),
    )
}

/// Read the default build path and validated ownership entries without loading game data.
pub fn clean_destinations(root: &Path) -> io::Result<(PathBuf, Vec<PathBuf>, Vec<PathBuf>)> {
    let build = resolve_destination(&configured_path(root, &crate::rules::layout(root)?))?;
    let paths = |kind| -> io::Result<Vec<PathBuf>> {
        Ok(recorded_destinations(root, kind)?
            .into_iter()
            .map(|(_, path)| path)
            .collect())
    };
    Ok((build, paths("builds")?, paths("deployments")?))
}

pub(crate) fn discover(root: &Path, layout: &Layout, option: Option<&Path>) -> io::Result<Outputs> {
    let root = root.canonicalize()?;
    let configured = configured_path(&root, layout);
    let destination = resolve_destination(option.unwrap_or(&configured))?;
    let mut directories = Vec::new();
    let mut exclude = |dir: &Path| {
        if let Ok(relative) = dir.strip_prefix(&root)
            && !relative.as_os_str().is_empty()
        {
            directories.push(output_path_key(relative));
        }
    };
    exclude(&destination);
    if option.is_some()
        && let Ok(dir) = resolve(&configured)
    {
        exclude(&dir);
    }
    let mut latest = None;
    for (time, dir) in recorded_destinations(&root, "builds")? {
        exclude(&dir);
        latest = latest.max(Some((time, dir)));
    }
    for (_, dir) in recorded_destinations(&root, "deployments")? {
        exclude(&dir);
        exclude(&dir.with_added_extension("mod"));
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

fn recorded_destinations(root: &Path, kind: &str) -> io::Result<Vec<(SystemTime, PathBuf)>> {
    let mut result = Vec::new();
    let records = root.join(".pdx").join(kind);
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
                if record.version != 1
                    || record_path(root, &record.destination).file_name() != path.file_name()
                {
                    continue;
                }
                result.push((record.time, record.destination));
            }
        }
    }
    Ok(result)
}

/// Return the ownership record for a canonical destination. Its exact path bytes identify it.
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

// Discovery follows individual .pdx links even outside the entry directory.
fn check_source_links(root: &Path, dir: &Path, outputs: &Outputs) -> io::Result<()> {
    for entry in fs::read_dir(root.join(dir))? {
        let entry = entry?;
        let path = dir.join(entry.file_name());
        let kind = entry.file_type()?;
        if kind.is_symlink()
            && path.extension().is_some_and(|ext| ext == "pdx")
            && entry.path().is_file()
        {
            protect(&outputs.destination, &entry.path())?;
        } else if kind.is_dir()
            && !crate::excluded_dir(&path)
            && !outputs.directories.contains(&output_path_key(&path))
        {
            check_source_links(root, &path, outputs)?;
        }
    }
    Ok(())
}

fn check_inputs(root: &Path, selection: &Selection, outputs: &Outputs) -> io::Result<()> {
    let destination = &outputs.destination;
    let source = selection.layout.source();
    // Root-level entries share the plain tree. Discovery prunes all outputs there.
    if !source.as_os_str().is_empty() {
        protect(destination, &root.join(source))?;
    }
    if root.join(source).is_dir() {
        check_source_links(root, source, outputs)?;
    }
    protect(destination, &root.join(".pdx"))?;
    protect(destination, &root.join(".pdx/builds"))?;
    if let Some(store) = crate::rules::store() {
        protect(destination, &store)?;
    }
    if let Some(home) = std::env::home_dir() {
        protect(destination, &home.join(".pdx"))?;
        protect(destination, &home.join(".pdx/vanilla"))?;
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
    before_scan: impl FnOnce(&Outputs),
) -> Result<Outputs, Box<ConfigDiagnostic>> {
    discover(root, &selection.layout, option)
        .and_then(|outputs| {
            check_inputs(root, selection, &outputs)?;
            before_scan(&outputs);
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
                && let Some(location) = &selection.layout.out_dir
            {
                diagnostic.range = location.range.clone();
                diagnostic.line = location.line;
            }
            Box::new(diagnostic)
        })
}

/// Validate the two deployment targets against the same protected inputs as a build.
pub(crate) fn deployment(
    root: &Path,
    selection: &Selection,
    outputs: &Outputs,
    path: &Path,
) -> io::Result<Option<PathBuf>> {
    for target in [path, &path.with_added_extension("mod")] {
        protect(&outputs.destination, target)?;
        let deploy = Outputs {
            destination: target.to_owned(),
            previous: None,
            directories: outputs.directories.clone(),
        };
        check_inputs(root, selection, &deploy)?;
    }
    Ok(recorded_destinations(root, "deployments")?
        .into_iter()
        .max()
        .map(|(_, dir)| dir)
        .filter(|dir| dir != path && (dir.is_dir() || dir.with_added_extension("mod").exists())))
}

//! Ownership and reconciliation of a build destination.
use pdx_analysis::output_path_key as key;
use pdx_emit::RenderedMod;
use pdx_project::{BuildRecord as Record, resolve_destination};
use serde::Serialize;
use std::{
    collections::BTreeMap,
    fs::{self, File},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    time::SystemTime,
};

mod transaction;
pub use transaction::{Approvals, Destination, clean};

type Files = BTreeMap<PathBuf, String>;

// Reports can refer to unowned native paths that cannot be stored in a record.
fn display_path<S: serde::Serializer>(path: &Path, serializer: S) -> Result<S::Ok, S::Error> {
    serializer.collect_str(&path.display())
}

#[derive(Default, Serialize)]
pub struct Operation {
    #[serde(serialize_with = "display_path")]
    pub destination: PathBuf,
    created: Vec<PathBuf>,
    replaced: Vec<PathBuf>,
    removed: Vec<PathBuf>,
    kept: usize,
    pub refused: Vec<Refusal>,
}

impl Operation {
    pub fn new(destination: PathBuf) -> Self {
        Self {
            destination,
            ..Self::default()
        }
    }
}

#[derive(Serialize)]
pub struct Refusal {
    #[serde(serialize_with = "display_path")]
    pub path: PathBuf,
    pub reason: &'static str,
}

#[derive(Default)]
struct Disk {
    // Index by portable name, but access files using their actual spelling.
    files: BTreeMap<PathBuf, (PathBuf, Option<String>)>,
    dirs: BTreeMap<PathBuf, PathBuf>,
}

fn hash_file(path: &Path) -> io::Result<String> {
    Ok(blake3::Hasher::new()
        .update_reader(File::open(path)?)?
        .finalize()
        .to_string())
}

impl Disk {
    fn scan(&mut self, root: &Path, work: &Path, dir: &Path, owned: &Files) -> io::Result<()> {
        for entry in fs::read_dir(root.join(dir))? {
            let entry = entry?;
            if entry.path() == work {
                continue;
            }
            let path = dir.join(entry.file_name());
            let name = key(&path);
            if self.files.contains_key(&name) || self.dirs.contains_key(&name) {
                return Err(io::Error::other(format!(
                    "ambiguous output path: {}",
                    path.display()
                )));
            }
            let kind = entry.file_type()?;
            if kind.is_dir() {
                self.dirs.insert(name, path.clone());
                self.scan(root, work, &path, owned)?;
            } else {
                // Links and special files never match a recorded digest.
                let hash = if kind.is_file() && owned.contains_key(&name) {
                    Some(hash_file(&entry.path())?)
                } else {
                    None
                };
                self.files.insert(name, (path, hash));
            }
        }
        Ok(())
    }

    fn target(&self, path: &Path) -> PathBuf {
        for parent in path.ancestors().skip(1) {
            if let Some(actual) = self.dirs.get(&key(parent)) {
                return actual.join(path.strip_prefix(parent).unwrap());
            }
        }
        path.to_owned()
    }
}

/// Previous files and the disk inventory are indexed by portable path.
fn plan(
    new: &Files,
    previous: Option<&Files>,
    disk: &Disk,
    mut edits: Option<&mut Vec<PathBuf>>,
) -> Operation {
    let mut op = Operation::default();

    let wanted: Files = new.iter().map(|(p, h)| (key(p), h.clone())).collect();
    for (name, (path, hash)) in &disk.files {
        let next = wanted.get(name);
        let old = previous.and_then(|owned| owned.get(name));
        let reason = if previous.is_none() {
            "destination is not owned"
        } else if old.is_none() && next.is_some() {
            "file is not owned"
        } else if old.is_none() || (next.is_some() && next == hash.as_ref()) {
            op.kept += 1;
            continue;
        } else if old != hash.as_ref() {
            if hash.is_some()
                && let Some(paths) = &mut edits
            {
                paths.push(path.clone());
                continue;
            }
            "owned file was edited"
        } else {
            if next.is_some() {
                op.replaced.push(path.clone());
            } else {
                op.removed.push(path.clone());
            }
            continue;
        };
        op.refused.push(Refusal {
            path: path.clone(),
            reason,
        });
    }
    if previous.is_none() && disk.files.is_empty() && !disk.dirs.is_empty() {
        op.refused.push(Refusal {
            path: ".".into(),
            reason: "destination is not owned",
        });
    }
    for path in new.keys() {
        let name = key(path);
        if disk.files.contains_key(&name) {
            continue;
        }
        if disk.dirs.contains_key(&name)
            || name.ancestors().skip(1).any(|p| disk.files.contains_key(p))
        {
            op.refused.push(Refusal {
                path: path.clone(),
                reason: "path blocked by a file or directory",
            });
        } else {
            op.created.push(disk.target(path));
        }
    }
    if !op.refused.is_empty() {
        op.created.clear();
        op.replaced.clear();
        op.removed.clear();
    }
    op
}

// Stage plain files outside the destination so the plan sees the exact bytes
// that will be installed, with only one pass over each source.
fn stage(root: &Path, temp: &Path, rendered: &RenderedMod) -> io::Result<Files> {
    let mut files = Files::new();
    for (path, bytes) in &rendered.files {
        let target = temp.join(path);
        fs::create_dir_all(target.parent().unwrap())?;
        File::create_new(target)?.write_all(bytes)?;
        files.insert(path.clone(), blake3::hash(bytes).to_string());
    }
    let mut buffer = [0; 65536];
    for path in &rendered.copies {
        let mut source = File::open(root.join(path))?;
        let target = temp.join(path);
        fs::create_dir_all(target.parent().unwrap())?;
        let mut copy = File::create_new(target)?;
        let mut hash = blake3::Hasher::new();
        loop {
            let n = source.read(&mut buffer)?;
            if n == 0 {
                break;
            }
            hash.update(&buffer[..n]);
            copy.write_all(&buffer[..n])?;
        }
        files.insert(path.clone(), hash.finalize().to_string());
    }
    Ok(files)
}

fn validate_path(path: &Path) -> io::Result<()> {
    if path.to_str().is_none() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("output path is not UTF-8: {}", path.display()),
        ));
    }
    Ok(())
}

// Include directories because even distinct files can create ambiguous parents.
fn index_sources(rendered: &RenderedMod) -> io::Result<BTreeMap<PathBuf, &PathBuf>> {
    let mut sources = BTreeMap::new();
    let mut dirs = BTreeMap::new();
    for path in rendered.files.keys().chain(&rendered.copies) {
        validate_path(path)?;
        let name = key(path);
        if dirs.contains_key(&name) || sources.insert(name, path).is_some() {
            return Err(io::Error::other(format!(
                "ambiguous output path: {}",
                path.display()
            )));
        }
        for dir in path.ancestors().skip(1) {
            let name = key(dir);
            if sources.contains_key(&name) || dirs.insert(name, dir).is_some_and(|old| old != dir) {
                return Err(io::Error::other(format!(
                    "ambiguous output directory: {}",
                    dir.display()
                )));
            }
        }
    }
    Ok(sources)
}

fn launcher_bytes(path: &Path, descriptor: &[u8]) -> io::Result<Vec<u8>> {
    let text = std::str::from_utf8(descriptor).map_err(io::Error::other)?;
    let body = text.trim_start_matches('\u{feff}');
    let document = pdxscript::script::parse(body, "descriptor.mod").map_err(io::Error::other)?;
    let mut launcher = text.to_owned();
    let offset = text.len() - body.len();
    for item in document.items.into_iter().rev() {
        if let pdxscript::script::ItemKind::Entry(entry) = item.kind
            && entry.key == "path"
            && let Some(span) = item.span
        {
            let line = body[..span.start].rfind('\n').map_or(0, |i| i + 1);
            let end = body[span.end..]
                .find('\n')
                .map_or(body.len(), |i| span.end + i + 1);
            let range = if body[line..span.start].trim().is_empty()
                && body[span.end..end].trim().is_empty()
            {
                line..end
            } else {
                span.start..span.end
            };
            launcher.replace_range(offset + range.start..offset + range.end, "");
        }
    }
    if launcher.len() > offset && !launcher.ends_with('\n') {
        launcher.push('\n');
    }
    let path = path
        .to_str()
        .ok_or_else(|| io::Error::other("invalid launcher path"))?;
    #[cfg(windows)]
    let path = if let Some(unc) = path.strip_prefix(r"\\?\UNC\") {
        format!("//{unc}")
    } else {
        path.strip_prefix(r"\\?\").unwrap_or(path).to_owned()
    }
    .replace('\\', "/");
    if path.contains(['"', '\r', '\n']) {
        return Err(io::Error::other("invalid launcher path"));
    }
    launcher.push_str(&format!("path=\"{path}\"\n"));
    Ok(launcher.into_bytes())
}

fn stage_deployment(path: &Path, staged: &Path, build: &Record) -> io::Result<Files> {
    let name = Path::new(path.file_name().unwrap());
    let mut files = Files::new();
    // Reconciliation preserves existing casing and Unicode spelling on disk.
    let mut disk = Disk::default();
    disk.scan(
        &build.destination,
        &build.destination.join(".pdx-write"),
        Path::new(""),
        &Files::new(),
    )?;
    for (source, digest) in &build.files {
        if source
            .components()
            .any(|part| !matches!(part, std::path::Component::Normal(_)))
        {
            return Err(io::Error::other("invalid build path"));
        }
        let relative = name.join(source);
        let target = staged.join(&relative);
        fs::create_dir_all(target.parent().unwrap())?;
        let (actual, _) = disk
            .files
            .get(&key(source))
            .ok_or_else(|| io::Error::other(format!("missing build file: {}", source.display())))?;
        let input = build.destination.join(actual);
        if !input.symlink_metadata()?.is_file() {
            return Err(io::Error::other(format!(
                "invalid build file: {}",
                input.display()
            )));
        }
        fs::copy(input, &target)?;
        if hash_file(&target)? != *digest {
            return Err(io::Error::other(format!(
                "build changed: {}",
                source.display()
            )));
        }
        files.insert(relative, digest.clone());
    }
    let descriptor = fs::read(staged.join(name).join("descriptor.mod"))?;
    let launcher = launcher_bytes(path, &descriptor)?;
    let outer = name.with_added_extension("mod");
    fs::write(staged.join(&outer), &launcher)?;
    files.insert(outer, blake3::hash(&launcher).to_string());
    Ok(files)
}

#[cfg(test)]
fn write(
    root: &Path,
    destination: &Path,
    rendered: RenderedMod,
    switched: bool,
) -> io::Result<Operation> {
    Destination::open(root, destination)?
        .write(root, rendered, switched, None)
        .map(Option::unwrap)
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn launcher_replaces_only_top_level_paths() {
        let bytes=launcher_bytes(Path::new("/mods/echo"),b"\xef\xbb\xbfname=\"Test\" path=\"old\" tags={ path=\"nested\" }\r\npath=\"second\" version=\"1\"").unwrap();
        assert_eq!(bytes, b"\xef\xbb\xbfname=\"Test\"  tags={ path=\"nested\" }\r\n version=\"1\"\npath=\"/mods/echo\"\n");
    }

    #[test]
    fn equivalent_names_use_the_existing_spelling() {
        let path = PathBuf::from("Events/Café.txt");
        let mut disk = Disk::default();
        disk.files
            .insert(key(&path), (path.clone(), Some("old".into())));
        let previous = Files::from([(key(&path), "old".into())]);
        let next = Files::from([("events/cafe\u{301}.TXT".into(), "new".into())]);
        assert_eq!(plan(&next, Some(&previous), &disk, None).replaced, [path]);
        assert_eq!(
            plan(&next, Some(&Files::new()), &disk, None).refused.len(),
            1
        );
    }

    proptest! {
        #[test]
        fn never_overwrite_unrecorded_content(steps in prop::collection::vec((0..3u8,0..4u8,prop::option::of(0..5u8)),1..80)) {
            let mut previous = None;
            let mut disk = Disk::default();
            let mut new = Files::new();
            for (action,index,content) in steps {
                let path = PathBuf::from(index.to_string());
                match action {
                    0 => {
                        if let Some(value) = content {new.insert(path,value.to_string());}
                        else {new.remove(&path);}
                    }
                    1 => {
                        if let Some(value) = content {disk.files.insert(path.clone(),(path,Some(value.to_string())));}
                        else {disk.files.remove(&path);}
                    }
                    _ => {
                        let op = plan(&new,previous.as_ref(),&disk,None);
                        if !op.refused.is_empty() {
                            prop_assert!(op.created.is_empty() && op.removed.is_empty() && op.replaced.is_empty());
                            continue;
                        }
                        for p in op.removed.iter().chain(&op.replaced) {
                            let (_,hash) = disk.files.remove(p).unwrap();
                            prop_assert_eq!(hash.as_ref(),previous.as_ref().unwrap().get(p));
                        }
                        for p in op.created.iter().chain(&op.replaced) {
                            prop_assert!(disk.files.insert(p.clone(),(p.clone(),Some(new[p].clone()))).is_none());
                        }
                        for (p,h) in &new {
                            prop_assert_eq!(disk.files[p].1.as_ref(),Some(h));
                        }
                        previous = Some(new.clone());
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod write_tests {
    use super::*;

    #[test]
    fn reject_ambiguous_sources_before_writing() {
        for names in [
            ["README.txt", "readme.txt"],
            ["Foo/a", "foo/b"],
            ["Foo", "foo/b"],
        ] {
            let project = tempfile::tempdir().unwrap();
            let root = project.path();
            let out = root.join("out");
            let rendered = RenderedMod {
                files: names
                    .into_iter()
                    .map(|name| (name.into(), vec![1]))
                    .collect(),
                copies: vec![],
            };
            assert!(write(root, &out, rendered, false).is_err());
            assert!(!out.exists());
        }
    }

    #[test]
    fn parent_after_missing_component_keeps_ownership() {
        let project = tempfile::tempdir().unwrap();
        let root = project.path();
        for path in ["missing/../release", "missing/../release", "release"] {
            let rendered = RenderedMod {
                files: BTreeMap::from([("file".into(), vec![1])]),
                copies: vec![],
            };
            let op = write(root, &root.join(path), rendered, false).unwrap();
            assert!(op.refused.is_empty());
        }
        assert_eq!(fs::read_dir(root.join(".pdx/builds")).unwrap().count(), 1);
    }

    #[cfg(unix)]
    #[test]
    fn reject_non_utf8_copy_before_writing() {
        use std::os::unix::ffi::OsStrExt;
        let project = tempfile::tempdir().unwrap();
        let root = project.path();
        let out = root.join("out");
        let name = PathBuf::from(std::ffi::OsStr::from_bytes(b"bad\xff"));

        let rendered = RenderedMod {
            files: BTreeMap::new(),
            copies: vec![name],
        };
        assert_eq!(
            write(root, &out, rendered, false).err().unwrap().kind(),
            io::ErrorKind::InvalidInput
        );
        assert!(!out.exists());
    }
}

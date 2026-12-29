//! Ownership and reconciliation of a build destination.
use pdx_analysis::output_path_key as key;
use pdx_emit::RenderedMod;
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs::{self, File},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    time::SystemTime,
};

type Files = BTreeMap<PathBuf, String>;

#[derive(Serialize, Deserialize)]
struct Record {
    version: u32,
    destination: PathBuf,
    build_id: String,
    time: SystemTime,
    files: Files,
}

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

impl Disk {
    fn scan(&mut self, root: &Path, dir: &Path, owned: &Files) -> io::Result<()> {
        for entry in fs::read_dir(root.join(dir))? {
            let entry = entry?;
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
                self.scan(root, &path, owned)?;
            } else {
                // Links and special files never match a recorded digest.
                let hash = if kind.is_file() && owned.contains_key(&name) {
                    Some(
                        blake3::Hasher::new()
                            .update_reader(File::open(entry.path())?)?
                            .finalize()
                            .to_string(),
                    )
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
fn plan(new: &Files, previous: Option<&Files>, disk: &Disk) -> Operation {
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

fn apply(
    destination: &Path,
    op: &Operation,
    rendered: &RenderedMod,
    sources: &BTreeMap<PathBuf, &PathBuf>,
    temp: &Path,
) -> io::Result<()> {
    fs::create_dir_all(destination)?;
    for (path, replace) in op
        .created
        .iter()
        .map(|p| (p, false))
        .chain(op.replaced.iter().map(|p| (p, true)))
    {
        let target = destination.join(path);
        fs::create_dir_all(target.parent().unwrap())?;
        let source = sources[&key(path)];
        // Replacing the directory entry leaves other hard links untouched.
        let mut file = tempfile::NamedTempFile::new_in(target.parent().unwrap())?;
        if let Some(bytes) = rendered.files.get(source) {
            file.write_all(bytes)?;
        } else {
            io::copy(&mut File::open(temp.join(source))?, &mut file)?;
        }
        if replace {
            file.persist(target)?;
        } else {
            file.persist_noclobber(target)?;
        }
    }
    for path in &op.removed {
        fs::remove_file(destination.join(path))?;
        for dir in path
            .ancestors()
            .skip(1)
            .take_while(|p| !p.as_os_str().is_empty())
        {
            if let Err(err) = fs::remove_dir(destination.join(dir)) {
                if err.kind() == io::ErrorKind::DirectoryNotEmpty {
                    break;
                }
                return Err(err);
            }
        }
    }
    Ok(())
}

// Resolve existing symlinks before interpreting a later parent component.
// A missing component followed by ".." need not be created.
fn resolve_destination(destination: &Path) -> io::Result<PathBuf> {
    let absolute = std::path::absolute(destination)?;
    let mut dir = absolute.as_path();
    while !dir.try_exists()? {
        dir = dir
            .parent()
            .ok_or_else(|| io::Error::other("invalid destination"))?;
    }
    let mut resolved = dir.canonicalize()?;
    for part in absolute.strip_prefix(dir).unwrap().components() {
        if part == std::path::Component::ParentDir {
            resolved.pop();
        } else {
            resolved.push(part);
            if resolved.is_symlink() {
                return Err(io::Error::other("symbolic link in output path"));
            }
            if resolved.try_exists()? {
                resolved = resolved.canonicalize()?;
            }
        }
    }
    Ok(resolved)
}

pub fn write(root: &Path, destination: &Path, rendered: RenderedMod) -> io::Result<Operation> {
    let state = root.join(".pdx");
    let records = state.join("builds");
    if destination.is_symlink() || state.is_symlink() || records.is_symlink() {
        return Err(io::Error::other(
            "expected directories without symbolic links",
        ));
    }
    let sources = index_sources(&rendered)?;
    let dest = resolve_destination(destination)?;
    validate_path(&dest)?;
    if dest.starts_with(&state) || state.starts_with(&dest) {
        return Err(io::Error::other("destination overlaps project state"));
    }
    let id = blake3::hash(dest.as_os_str().as_encoded_bytes());
    let path = records.join(format!("{id}.json"));
    let previous = match File::open(&path) {
        Ok(file) => {
            let record: Record = serde_json::from_reader(file)?;
            if record.version != 1 || record.destination != dest {
                return Err(io::Error::other("invalid build record"));
            }
            Some(record)
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => None,
        Err(e) => return Err(e),
    };
    let mut disk = Disk::default();
    let owned = previous.as_ref().map(|r| {
        r.files
            .iter()
            .map(|(p, h)| (key(p), h.clone()))
            .collect::<Files>()
    });
    if dest.try_exists()? {
        disk.scan(
            &dest,
            Path::new(""),
            owned.as_ref().unwrap_or(&Files::new()),
        )?;
    }
    let temp = tempfile::tempdir()?;
    let files = stage(root, temp.path(), &rendered)?;
    let mut op = plan(&files, owned.as_ref(), &disk);
    op.destination = destination.to_owned();
    if !op.refused.is_empty() {
        return Ok(op);
    }
    fs::create_dir_all(&records)?;
    let ignore = state.join(".gitignore");
    if !ignore.try_exists()? {
        File::create_new(ignore)?.write_all(b"*\n")?;
    }
    apply(&dest, &op, &rendered, &sources, temp.path())?;
    if previous.is_none_or(|r| r.files != files)
        || !op.created.is_empty()
        || !op.replaced.is_empty()
    {
        let mut file = tempfile::NamedTempFile::new_in(records)?;
        let record = Record {
            version: 1,
            destination: dest,
            build_id: temp
                .path()
                .file_name()
                .unwrap()
                .to_string_lossy()
                .into_owned(),
            time: SystemTime::now(),
            files,
        };
        serde_json::to_writer(&mut file, &record)?;
        file.persist(path)?;
    }
    Ok(op)
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn equivalent_names_use_the_existing_spelling() {
        let path = PathBuf::from("Events/Café.txt");
        let mut disk = Disk::default();
        disk.files
            .insert(key(&path), (path.clone(), Some("old".into())));
        let previous = Files::from([(key(&path), "old".into())]);
        let next = Files::from([("events/cafe\u{301}.TXT".into(), "new".into())]);
        assert_eq!(plan(&next, Some(&previous), &disk).replaced, [path]);
        assert_eq!(plan(&next, Some(&Files::new()), &disk).refused.len(), 1);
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
                        let op = plan(&new,previous.as_ref(),&disk);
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
            assert!(write(root, &out, rendered).is_err());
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
            let op = write(root, &root.join(path), rendered).unwrap();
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
            write(root, &out, rendered).err().unwrap().kind(),
            io::ErrorKind::InvalidInput
        );
        assert!(!out.exists());
    }
}

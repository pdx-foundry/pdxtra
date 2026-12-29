use super::*;
use crate::confirmation::Confirm;
use serde::Deserialize;
use std::{collections::BTreeSet, path::Component};
use tempfile::NamedTempFile;

mod clean;
pub use clean::clean;

#[derive(Clone, Copy, PartialEq)]
enum Access {
    Write,
    Preview,
    Clean,
}

enum Input<'a> {
    Clean(&'a str),
    Build(RenderedMod),
    Install(&'a Record),
}

pub struct Destination {
    pub path: PathBuf,
    pub recovered: bool,
    deployment: bool,
    record: PathBuf,
    work: PathBuf,
    _lock: File,
}

// Only the intent makes a transaction live. Removing it commits the record
// and files together. All backups must survive until that point.
#[derive(Serialize, Deserialize)]
struct Intent {
    record: PathBuf,
    scratch: String,
    had_record: bool,
    installed: BTreeMap<PathBuf, (PathBuf, String)>,
    saved: Files,
    new_dirs: BTreeSet<PathBuf>,
}

// A checkpoint precedes each fallible transaction step. Tests can fail the
// step or stop execution without entering the error handler.
type Checkpoint<'a> = dyn FnMut(&'static str) -> io::Result<()> + 'a;

fn is_mount(path: &Path) -> io::Result<bool> {
    if !path.is_dir() {
        return Ok(false);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let Some(parent) = path.parent() else {
            return Ok(true);
        };
        if path.metadata()?.dev() != parent.metadata()?.dev() {
            return Ok(true);
        }
        // Bind mounts can have the same device number but a different mount ID.
        #[cfg(target_os = "linux")]
        {
            use std::os::fd::AsRawFd;
            fn mount_id(dir: &Path) -> Option<u64> {
                let file = File::open(dir).ok()?;
                let info =
                    fs::read_to_string(format!("/proc/self/fdinfo/{}", file.as_raw_fd())).ok()?;
                info.lines()
                    .find_map(|line| line.strip_prefix("mnt_id:")?.trim().parse().ok())
            }
            if let (Some(a), Some(b)) = (mount_id(path), mount_id(parent)) {
                return Ok(a != b);
            }
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        Ok(path.symlink_metadata()?.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0)
    }
    #[cfg(not(windows))]
    Ok(false)
}

impl Destination {
    pub fn open(root: &Path, destination: &Path) -> io::Result<Self> {
        let path = resolve_destination(destination)?;
        let mounted = is_mount(&path)?;
        Self::open_resolved(root, path, mounted)
    }

    fn open_resolved(root: &Path, path: PathBuf, mounted: bool) -> io::Result<Self> {
        Self::lock(root, path, mounted, false, Access::Write)
    }

    pub fn pending(path: &Path) -> bool {
        path.parent()
            .unwrap()
            .join(".pdx-write")
            .join(path.file_name().unwrap())
            .join("intent")
            .exists()
    }

    pub fn deployment(root: &Path, path: &Path) -> io::Result<Self> {
        Self::lock(root, resolve_destination(path)?, false, true, Access::Write)
    }

    fn lock(
        root: &Path,
        path: PathBuf,
        mounted: bool,
        deployment: bool,
        access: Access,
    ) -> io::Result<Self> {
        validate_path(&path)?;
        // A subprocess can receive a regular Windows path for a project
        // discovered under its verbatim (canonical) path.
        let root = root.canonicalize()?;
        let state = root.join(".pdx");
        if state.is_symlink()
            || state.join("builds").is_symlink()
            || path.starts_with(&state)
            || state.starts_with(&path)
        {
            return Err(io::Error::other("unsafe project state or destination"));
        }
        let mut record = pdx_project::record_path(&root, &path);
        if deployment {
            let dir = state.join("deployments");
            if dir.is_symlink() {
                return Err(io::Error::other("unsafe deployment state"));
            }
            record = dir.join(record.file_name().unwrap());
        }
        // Let the filesystem apply its own case and Unicode equivalence to
        // the lock name, even when the destination does not yet exist.
        let area = path
            .parent()
            .ok_or_else(|| io::Error::other("invalid destination"))?
            .join(".pdx-write");
        if key(&path).starts_with(key(&area)) {
            return Err(io::Error::other(
                "destination overlaps transaction directory",
            ));
        }
        let work = if mounted {
            path.join(".pdx-write")
        } else {
            area.join(path.file_name().unwrap())
        };
        let lock_path = work.join("writer.lock");
        if (!mounted && area.is_symlink())
            || work.is_symlink()
            || lock_path.is_symlink()
            || work.join("intent").is_symlink()
            || work.join("owner.json").is_symlink()
        {
            return Err(io::Error::other("symbolic link in transaction directory"));
        }
        if mounted
            && work.try_exists()?
            && !lock_path.is_file()
            && fs::read_dir(&work)?.next().is_some()
        {
            return Err(io::Error::other(format!(
                "transaction directory already in use: {}",
                work.display()
            )));
        }
        // The writer lock survives manual removal of the output. Never
        // recreate its parent on a potentially disconnected volume.
        if access == Access::Write {
            fs::create_dir_all(&work)?;
        }
        let lock = File::options()
            .read(true)
            .write(access != Access::Preview)
            .create(access == Access::Write)
            .truncate(false)
            .open(&lock_path)
            .map_err(|e| {
                io::Error::new(
                    e.kind(),
                    format!(
                        "Cannot open {}. Check that the volume is connected. {e}",
                        lock_path.display()
                    ),
                )
            })?;
        let locked = if access == Access::Preview {
            lock.try_lock_shared()
        } else {
            lock.try_lock()
        };
        locked.map_err(|e| {
            io::Error::other(format!("destination lock {}: {e}", lock_path.display()))
        })?;
        let mut output = Self {
            deployment,
            path,
            record,
            work,
            _lock: lock,
            recovered: false,
        };
        if access == Access::Preview {
            return Ok(output);
        }
        ignore_state(&output.work)?;
        let journal = output.work.join("intent");
        if journal.try_exists()? {
            let intent: Intent = serde_json::from_reader(File::open(journal)?)?;
            if intent.record != output.record {
                return Err(io::Error::other(format!(
                    "pending recovery belongs to {}",
                    intent.record.display()
                )));
            }
            output
                .rollback(&intent)
                .map_err(|e| io::Error::other(format!("recover {}: {e}", output.path.display())))?;
            output.recovered = true;
        }
        Ok(output)
    }

    pub fn write(
        &self,
        root: &Path,
        rendered: RenderedMod,
        switched: bool,
        confirm: Option<&mut Confirm>,
    ) -> io::Result<Option<Operation>> {
        self.run(root, rendered, switched, confirm, &mut |_| Ok(()))
    }

    pub fn previous_record(&self) -> io::Result<Option<Record>> {
        match File::open(&self.record) {
            Ok(file) => {
                let record: Record = serde_json::from_reader(file)?;
                if record.version != 1 || record.destination != self.path {
                    return Err(io::Error::other("invalid build record"));
                }
                // Older builds predate owner markers. Deployments always had one.
                let owner = self.work.join("owner.json");
                if owner.try_exists()? {
                    let committed: Intent = serde_json::from_reader(File::open(owner)?)?;
                    if committed.record != self.record {
                        return Ok(None);
                    }
                } else if self.deployment {
                    return Ok(None);
                }
                Ok(Some(record))
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        }
    }

    fn run(
        &self,
        root: &Path,
        rendered: RenderedMod,
        switched: bool,
        confirm: Option<&mut Confirm>,
        step: &mut Checkpoint,
    ) -> io::Result<Option<Operation>> {
        self.commit(root, Input::Build(rendered), switched, confirm, step)
    }

    // Deployment paths are relative to the mod directory so the sibling
    // launcher descriptor participates in the same journal as the tree.
    pub fn base(&self) -> &Path {
        if self.deployment {
            self.path.parent().unwrap()
        } else {
            &self.path
        }
    }

    fn scan(&self, owned: Option<&Files>) -> io::Result<Disk> {
        let mut disk = Disk::default();
        let empty = Files::new();
        let owned = owned.unwrap_or(&empty);
        if self.path.is_symlink() {
            return Err(io::Error::other("symbolic link at destination"));
        }
        if self.path.try_exists()? {
            disk.scan(
                self.base(),
                &self.work,
                self.path.strip_prefix(self.base()).unwrap(),
                owned,
            )?;
        }
        if self.deployment {
            let launcher = self.path.with_added_extension("mod");
            let path = launcher.strip_prefix(self.base()).unwrap();
            if launcher.is_symlink() || (launcher.try_exists()? && !launcher.is_file()) {
                return Err(io::Error::other(format!(
                    "invalid launcher descriptor: {}",
                    launcher.display()
                )));
            }
            if launcher.try_exists()? {
                let hash = owned
                    .contains_key(&key(path))
                    .then(|| hash_file(&launcher))
                    .transpose()?;
                disk.files.insert(key(path), (path.into(), hash));
            }
        }
        Ok(disk)
    }

    pub fn install(
        &self,
        root: &Path,
        build: &Record,
        switched: bool,
        confirm: Option<&mut Confirm>,
    ) -> io::Result<Option<Operation>> {
        self.commit(root, Input::Install(build), switched, confirm, &mut |_| {
            Ok(())
        })
    }

    fn commit(
        &self,
        root: &Path,
        input: Input,
        switched: bool,
        confirm: Option<&mut Confirm>,
        step: &mut Checkpoint,
    ) -> io::Result<Option<Operation>> {
        let previous = self.previous_record()?;
        let cleaning = matches!(input, Input::Clean(_));
        if let Input::Clean(id) = input
            && previous.as_ref().is_none_or(|r| r.build_id != id)
        {
            return Err(io::Error::other("ownership changed during cleanup"));
        }
        let mut owned = previous.as_ref().map(|r| {
            r.files
                .iter()
                .map(|(p, h)| (key(p), h.clone()))
                .collect::<Files>()
        });
        let before = self.scan(owned.as_ref())?;
        step("prepare output")?;
        let temp = tempfile::Builder::new()
            .prefix(".pdx-write-")
            .tempdir_in(&self.work)?;
        let staged = temp.path().join("new");
        let (files, build_id) = match input {
            Input::Clean(id) => (Files::new(), Some(id)),
            Input::Build(rendered) => {
                let sources = index_sources(&rendered)?;
                if self.work.starts_with(&self.path)
                    && sources.keys().any(|p| p.starts_with(".pdx-write"))
                {
                    return Err(io::Error::other("output overlaps transaction directory"));
                }
                (
                    stage(root, &staged, &rendered)
                        .map_err(|e| io::Error::new(e.kind(), format!("prepare output: {e}")))?,
                    None,
                )
            }
            Input::Install(build) => (
                super::stage_deployment(&self.path, &staged, build)?,
                Some(build.build_id.as_str()),
            ),
        };
        let sources: BTreeMap<_, _> = files.keys().map(|path| (key(path), path)).collect();
        let mut edits = Vec::new();
        let mut op = plan(
            &files,
            owned.as_ref(),
            &before,
            confirm.as_ref().map(|_| &mut edits),
        );
        op.destination = self.path.clone();
        if !op.refused.is_empty() {
            return Ok(Some(op));
        }
        if let Some(ask) = confirm
            && !edits.is_empty()
        {
            if !ask(self.base(), &edits)? {
                return Ok(None);
            }
            // Only this transaction accepts the exact bytes shown for approval.
            for path in edits {
                let name = key(&path);
                let digest = before.files[&name].1.clone().unwrap();
                owned.as_mut().unwrap().insert(name, digest);
            }
        }
        step("recheck output")?;
        let disk = self.scan(owned.as_ref())?;
        for name in owned.iter().flat_map(|files| files.keys()) {
            if before.files.get(name) != disk.files.get(name) {
                return Err(io::Error::other(format!(
                    "owned file changed during preparation: {}. Run the command again.",
                    name.display()
                )));
            }
        }
        op = plan(&files, owned.as_ref(), &disk, None);
        op.destination = self.path.clone();
        if !op.refused.is_empty()
            || (!switched
                && previous.as_ref().is_some_and(|r| {
                    r.files == files && build_id.is_none_or(|id| id == r.build_id)
                })
                && op.created.is_empty()
                && op.replaced.is_empty()
                && self.path.exists())
        {
            return Ok(Some(op));
        }
        let mut dirs = BTreeSet::new();
        if !cleaning && !self.base().try_exists()? {
            dirs.insert(PathBuf::new());
        }
        // The deployment root itself isn't part of the inventory. An empty
        // mod directory is valid on first use, even without an ownership record.
        let existing_root = self
            .path
            .is_dir()
            .then(|| self.path.strip_prefix(self.base()).unwrap());
        for path in &op.created {
            for dir in path
                .ancestors()
                .skip(1)
                .filter(|p| !p.as_os_str().is_empty())
            {
                if !disk.dirs.contains_key(&key(dir)) && Some(dir) != existing_root {
                    dirs.insert(dir.to_owned());
                }
            }
        }
        let intent = Intent {
            record: self.record.clone(),
            scratch: temp
                .path()
                .file_name()
                .unwrap()
                .to_str()
                .unwrap()
                .to_owned(),
            had_record: self.record.try_exists()?,
            installed: op
                .created
                .iter()
                .chain(&op.replaced)
                .map(|p| {
                    let source = sources[&key(p)];
                    (p.clone(), (source.clone(), files[source].clone()))
                })
                .collect(),
            saved: op
                .removed
                .iter()
                .chain(&op.replaced)
                .map(|p| {
                    let digest = owned.as_ref().unwrap()[&key(p)].clone();
                    (p.clone(), digest)
                })
                .collect(),
            new_dirs: dirs,
        };
        let next = self
            .publish_intent(root, &intent, files, build_id, step)
            .map_err(|e| io::Error::other(format!("prepare ownership record and intent: {e}")))?;
        let journal = self.work.join("intent");
        let scratch = temp.keep();
        let mut phase = "replace files";
        let result = (|| -> io::Result<()> {
            self.replace(&intent, &scratch, step)?;
            phase = "write ownership record";
            step(phase)?;
            next.persist(&self.record)?;
            phase = "commit output";
            step(phase)?;
            // Commit files and project identity together. Another project
            // may have reused an empty destination.
            fs::rename(&journal, self.work.join("owner.json"))
        })();
        if let Err(error) = result {
            if let Err(restore) = self.rollback(&intent) {
                return Err(io::Error::other(format!(
                    "{phase}: {error}; rollback failed: {restore}"
                )));
            }
            return Err(io::Error::other(format!("{phase}: {error}")));
        }
        if !cleaning {
            self.prune(&op.removed);
        }
        let _ = fs::remove_file(self.record.with_extension("old"));
        let _ = fs::remove_dir_all(scratch);
        Ok(Some(op))
    }

    fn forget(&self) -> io::Result<()> {
        fs::remove_file(&self.record)
    }

    fn publish_intent(
        &self,
        root: &Path,
        intent: &Intent,
        files: Files,
        build_id: Option<&str>,
        step: &mut Checkpoint,
    ) -> io::Result<NamedTempFile> {
        step("prepare record")?;
        let records = self.record.parent().unwrap();
        fs::create_dir_all(records)?;
        ignore_state(&root.join(".pdx"))?;
        let mut next = NamedTempFile::new_in(records)?;
        serde_json::to_writer(
            &mut next,
            &Record {
                version: 1,
                destination: self.path.clone(),
                build_id: build_id.unwrap_or(&intent.scratch).to_owned(),
                time: SystemTime::now(),
                files,
            },
        )?;
        let backup = self.record.with_extension("old");
        if intent.had_record {
            let mut old = NamedTempFile::new_in(records)?;
            io::copy(&mut File::open(&self.record)?, &mut old)?;
            old.persist(&backup)?;
        }
        let journal = self.work.join("intent");
        step("record intent")?;
        let mut file = NamedTempFile::new_in(&self.work)?;
        serde_json::to_writer(&mut file, intent)?;
        file.persist_noclobber(&journal)?;
        Ok(next)
    }

    fn replace(&self, intent: &Intent, scratch: &Path, step: &mut Checkpoint) -> io::Result<()> {
        for (path, digest) in &intent.saved {
            let old = scratch.join("old").join(path);
            step("prepare backup directory")?;
            fs::create_dir_all(old.parent().unwrap())?;
            step("save file")?;
            check_parents(self.base(), path)?;
            fs::rename(self.base().join(path), &old)?;
            step("verify saved file")?;
            if !old.symlink_metadata()?.is_file() || &hash_file(&old)? != digest {
                return Err(io::Error::other(format!(
                    "owned file changed during replacement: {}. Run the command again.",
                    path.display()
                )));
            }
        }
        for dir in &intent.new_dirs {
            step("create directory")?;
            check_parents(self.base(), dir)?;
            fs::create_dir(self.base().join(dir))?;
        }
        for (path, (source, _)) in &intent.installed {
            step("install file")?;
            check_parents(self.base(), path)?;
            move_new(scratch.join("new").join(source), self.base().join(path))?;
        }
        Ok(())
    }

    // Empty directories are cosmetic. Keep their permissions intact until
    // rollback is no longer possible.
    fn prune(&self, removed: &[PathBuf]) {
        for path in removed {
            for dir in path
                .ancestors()
                .skip(1)
                .take_while(|p| !p.as_os_str().is_empty())
            {
                if check_parents(self.base(), dir).is_err()
                    || fs::remove_dir(self.base().join(dir)).is_err()
                {
                    break;
                }
            }
        }
    }

    fn rollback(&self, intent: &Intent) -> io::Result<()> {
        let scratch = self.work.join(&intent.scratch);
        if !intent.scratch.starts_with(".pdx-write-")
            || Path::new(&intent.scratch).components().count() != 1
            || scratch.is_symlink()
            || !scratch.is_dir()
        {
            return Err(io::Error::other("invalid recovery directory"));
        }
        for path in intent
            .installed
            .keys()
            .chain(intent.installed.values().map(|(path, _)| path))
            .chain(intent.saved.keys())
            .chain(&intent.new_dirs)
        {
            if self.deployment
                && !(path.starts_with(self.path.file_name().unwrap())
                    || self.base().join(path) == self.path.with_added_extension("mod"))
            {
                return Err(io::Error::other("unsafe deployment recovery path"));
            }
            if path
                .components()
                .any(|c| !matches!(c, Component::Normal(_)))
                || path.ancestors().any(|p| {
                    scratch.join("old").join(p).is_symlink()
                        || scratch.join("new").join(p).is_symlink()
                })
            {
                return Err(io::Error::other("unsafe recovery path"));
            }
        }
        // Moving files back consumes the evidence of each forward move.
        // Repeating recovery after another interruption is therefore safe.
        for (path, (source, digest)) in &intent.installed {
            let staged = scratch.join("new").join(source);
            if !staged.try_exists()? {
                check_parents(self.base(), path)?;
                let target = self.base().join(path);
                if target.is_symlink() {
                    return Err(io::Error::other("symbolic link at recovery target"));
                }
                if target.try_exists()? {
                    if &hash_file(&target)? != digest {
                        return Err(io::Error::other(format!(
                            "file edited during recovery: {}",
                            target.display()
                        )));
                    }
                    fs::rename(target, staged)?;
                } else {
                    // Remember the missing installation before restoring its predecessor.
                    File::create_new(staged)?;
                }
            }
        }
        for path in intent.saved.keys() {
            let saved = scratch.join("old").join(path);
            if saved.try_exists()? {
                check_parents(self.base(), path)?;
                let target = self.base().join(path);
                fs::create_dir_all(target.parent().unwrap())?;
                move_new(saved, target)?;
            }
        }
        for dir in intent.new_dirs.iter().rev() {
            check_parents(self.base(), dir)?;
            match fs::remove_dir(self.base().join(dir)) {
                Ok(()) => (),
                Err(e)
                    if matches!(
                        e.kind(),
                        io::ErrorKind::NotFound | io::ErrorKind::DirectoryNotEmpty
                    ) => {}
                Err(e) => return Err(e),
            }
        }
        let backup = self.record.with_extension("old");
        if intent.had_record {
            if backup.try_exists()? {
                fs::rename(backup, &self.record)?;
            }
        } else if self.record.try_exists()? {
            fs::remove_file(&self.record)?;
        }
        fs::remove_file(self.work.join("intent"))?;
        let _ = fs::remove_dir_all(scratch);
        Ok(())
    }
}

// Never overwrite a file that appeared after planning. Recovery still needs
// the source if the move fails.
fn move_new(source: PathBuf, target: PathBuf) -> io::Result<()> {
    let mut file = tempfile::TempPath::try_from_path(source)?;
    file.disable_cleanup(true);
    file.persist_noclobber(target).map_err(|error| error.error)
}

fn check_parents(root: &Path, path: &Path) -> io::Result<()> {
    if path.ancestors().skip(1).any(|p| root.join(p).is_symlink()) {
        return Err(io::Error::other("symbolic link in output path"));
    }
    Ok(())
}

fn ignore_state(dir: &Path) -> io::Result<()> {
    match File::create_new(dir.join(".gitignore")) {
        Ok(mut file) => file.write_all(b"*\n"),
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => Ok(()),
        Err(e) => Err(e),
    }
}

#[derive(Default)]
pub struct Approvals(Files);

impl Approvals {
    pub fn review(
        &mut self,
        root: &Path,
        build: &Destination,
        deploy: &Destination,
        rendered: &RenderedMod,
    ) -> io::Result<bool> {
        index_sources(rendered)?;
        let temp = tempfile::tempdir_in(&build.work)?;
        let files = stage(root, temp.path(), rendered)?;
        self.collect(build, &files)?;
        let name = deploy.path.file_name().unwrap();
        let mut next: Files = files
            .into_iter()
            .map(|(p, h)| (Path::new(name).join(p), h))
            .collect();
        let launcher =
            launcher_bytes(&deploy.path, &fs::read(temp.path().join("descriptor.mod"))?)?;
        next.insert(
            Path::new(name).with_added_extension("mod"),
            blake3::hash(&launcher).to_string(),
        );
        self.collect(deploy, &next)?;
        if self.0.is_empty() {
            return Ok(true);
        }
        crate::confirmation::discard_edits(root, &self.0.keys().cloned().collect::<Vec<_>>())
    }

    fn collect(&mut self, target: &Destination, next: &Files) -> io::Result<()> {
        let Some(record) = target.previous_record()? else {
            return Ok(());
        };
        let owned = record
            .files
            .into_iter()
            .map(|(p, h)| (key(&p), h))
            .collect();
        let disk = target.scan(Some(&owned))?;
        let mut edits = Vec::new();
        let op = plan(next, Some(&owned), &disk, Some(&mut edits));
        if op.refused.is_empty() {
            for path in edits {
                let digest = disk.files[&key(&path)].1.clone().unwrap();
                self.0.insert(target.base().join(path), digest);
            }
        }
        Ok(())
    }

    pub fn check(&self, base: &Path, paths: &[PathBuf]) -> io::Result<bool> {
        for path in paths {
            let file = base.join(path);
            if self.0.get(&file) != Some(&hash_file(&file)?) {
                return Err(io::Error::other(format!(
                    "Edit changed since confirmation: {}",
                    file.display()
                )));
            }
        }
        Ok(true)
    }
}

#[cfg(test)]
mod tests;

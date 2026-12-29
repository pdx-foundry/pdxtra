use super::*;
use crate::{confirmation, deploy::DeployOptions, report::Report};
use serde_json::json;

#[derive(Serialize)]
struct Entry {
    destination: PathBuf,
    kind: &'static str,
    state: &'static str,
    selected: bool,
    remove: Vec<String>,
    keep: Vec<String>,
    edits: Vec<String>,
    error: Option<String>,
    #[serde(skip)]
    approvals: Approvals,
    #[serde(skip)]
    build_id: String,
    #[serde(skip)]
    directories: BTreeSet<PathBuf>,
}

impl Entry {
    fn new(destination: PathBuf, kind: &'static str, current: &Path) -> Self {
        let selected = destination != current;
        Self {
            destination,
            kind,
            selected,
            state: if selected { "previous" } else { "current" },
            remove: vec![],
            keep: vec![],
            edits: vec![],
            error: None,
            approvals: Approvals::default(),
            build_id: String::new(),
            directories: BTreeSet::new(),
        }
    }

    fn label(&self) -> String {
        format!(
            "{}  {}, {}",
            self.destination.display(),
            self.kind,
            self.state
        )
    }

    fn open(&self, root: &Path, access: Access) -> io::Result<Destination> {
        let path = &self.destination;
        if !path.is_absolute() || path.file_name().is_none() || resolve_destination(path)? != *path
        {
            return Err(io::Error::other("unsafe or redirected destination"));
        }
        let deploy = self.kind == "deployment";
        Destination::lock(
            root,
            path.clone(),
            !deploy && is_mount(path)?,
            deploy,
            access,
        )
    }

    fn collect_directories(&mut self, files: &Files) {
        for file in files.keys() {
            self.directories.extend(file.ancestors().skip(1).map(key));
        }
    }

    fn inspect(
        &mut self,
        root: &Path,
        discard: bool,
        recover: impl FnOnce() -> io::Result<bool>,
    ) -> io::Result<()> {
        let mut target = self.open(root, Access::Preview)?;
        if target.work.join("intent").try_exists()? {
            drop(target);
            if !recover()? {
                return Err(io::Error::other("Interrupted write pending recovery"));
            }
            target = self.open(root, Access::Clean)?;
        }
        let record = target
            .previous_record()?
            .ok_or_else(|| io::Error::other("destination is no longer owned by this project"))?;
        self.build_id = record.build_id;
        self.collect_directories(&record.files);
        let owned = record
            .files
            .into_iter()
            .map(|(p, h)| (key(&p), h))
            .collect();
        let disk = target.scan(Some(&owned))?;
        let mut edits = vec![];
        let op = plan(&Files::new(), Some(&owned), &disk, Some(&mut edits));
        for path in edits {
            let absolute = target.base().join(&path);
            self.edits.push(absolute.display().to_string());
            if discard {
                self.approvals
                    .0
                    .insert(absolute, disk.files[&key(&path)].1.clone().unwrap());
            }
        }
        if let Some(r) = op.refused.first() {
            self.error = Some(format!(
                "{}: {}",
                target.base().join(&r.path).display(),
                r.reason
            ));
        } else if !discard && !self.edits.is_empty() {
            self.error = Some("Owned file was edited. Use --discard-edits to review.".into());
        }
        let removing = self.selected && self.error.is_none();
        let mut retained = BTreeSet::new();
        for (name, (path, _)) in disk.files {
            let absolute = target.base().join(path);
            if removing && owned.contains_key(&name) {
                self.remove.push(absolute.display().to_string());
            } else {
                retained.extend(absolute.ancestors().map(Path::to_owned));
            }
        }
        for (name, dir) in &disk.dirs {
            if !self.directories.contains(name) {
                retained.extend(target.base().join(dir).ancestors().map(Path::to_owned));
            }
        }
        for dir in disk
            .dirs
            .into_values()
            .map(|p| target.base().join(p))
            .chain(target.path.is_dir().then(|| target.path.clone()))
        {
            if removing && !retained.contains(&dir) && !target.work.starts_with(&dir) {
                self.remove.push(dir.display().to_string());
            } else {
                retained.insert(dir);
            }
        }
        self.keep = retained
            .into_iter()
            .filter(|p| {
                p.starts_with(&target.path)
                    || (target.deployment && *p == target.path.with_added_extension("mod"))
            })
            .map(|p| p.display().to_string())
            .collect();
        Ok(())
    }

    fn apply(&mut self, root: &Path) -> io::Result<()> {
        let target = self.open(root, Access::Clean)?;
        if target.recovered
            && let Some(record) = target.previous_record()?
        {
            self.collect_directories(&record.files);
        }
        let mut check = |base: &Path, paths: &[PathBuf]| self.approvals.check(base, paths);
        let op = target
            .commit(
                root,
                Input::Clean(&self.build_id),
                true,
                Some(&mut check),
                &mut |_| Ok(()),
            )?
            .unwrap();
        if let Some(r) = op.refused.first() {
            return Err(io::Error::other(format!(
                "{}: {}",
                r.path.display(),
                r.reason
            )));
        }
        let disk = target.scan(None)?;
        for (name, dir) in disk.dirs.iter().rev() {
            if !self.directories.contains(name) {
                continue;
            }
            check_parents(target.base(), dir)?;
            remove_empty(&target.base().join(dir))?;
        }
        if !target.work.starts_with(&target.path) {
            remove_empty(&target.path)?;
        }
        let disk = target.scan(None)?;
        self.keep = disk
            .files
            .values()
            .map(|(p, _)| p)
            .chain(disk.dirs.values())
            .map(|p| target.base().join(p).display().to_string())
            .collect();
        if target.path.is_dir() {
            self.keep.push(target.path.display().to_string());
        }
        // The committed empty inventory remains discoverable until all
        // directory cleanup and reporting succeeds.
        target.forget()
    }
}

fn remove_empty(path: &Path) -> io::Result<()> {
    match fs::remove_dir(path) {
        Err(e)
            if matches!(
                e.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::DirectoryNotEmpty
            ) =>
        {
            Ok(())
        }
        result => result,
    }
}

fn select(entries: &mut [Entry], terminal: &mut impl Write) -> io::Result<bool> {
    loop {
        writeln!(terminal, "Recorded destinations of this project:")?;
        for (i, e) in entries.iter().enumerate() {
            writeln!(
                terminal,
                "  [{}] {}  {}",
                if e.selected { "x" } else { " " },
                i + 1,
                e.label()
            )?;
        }
        let Some(line) = confirmation::question(
            terminal,
            "Change the selection with a number. Enter continues.",
        )?
        else {
            return Ok(false);
        };
        if line.trim().is_empty() {
            return Ok(true);
        }
        if let Some(entry) = line
            .trim()
            .parse::<usize>()
            .ok()
            .and_then(|n| n.checked_sub(1))
            .and_then(|i| entries.get_mut(i))
        {
            entry.selected = !entry.selected;
        }
    }
}

fn run(root: &Path, dry: bool, discard: bool, report: &mut Report) -> io::Result<u8> {
    let (build, builds, deployments) = pdx_project::clean_destinations(root)?;
    let mut entries: Vec<_> = builds
        .into_iter()
        .map(|p| Entry::new(p, "build", &build))
        .collect();
    if !deployments.is_empty() {
        let current = DeployOptions::default().configured_path(root);
        if let Err(error) = &current {
            report.warning(
                "deployment-unavailable",
                format!(
                    "Cannot determine the current deployment. Select deployments manually. {error}"
                ),
            );
        }
        entries.extend(deployments.into_iter().map(|p| match &current {
            Ok(current) => Entry::new(p, "deployment", current),
            Err(_) => {
                let mut entry = Entry::new(p.clone(), "deployment", &p);
                entry.state = "unknown";
                entry
            }
        }));
    }
    entries.sort_by_key(|e| (!e.selected, e.kind, e.destination.clone()));
    if !dry && !entries.is_empty() && !select(&mut entries, &mut io::stderr().lock())? {
        return Ok(5);
    }
    for entry in &mut entries {
        let interactive = !dry && entry.selected;
        let label = entry.label();
        let mut cancelled = false;
        let result = entry.inspect(root, discard, || {
            if !interactive {
                return Ok(false);
            }
            cancelled = !confirmation::confirm(
                &mut io::stderr().lock(),
                &format!("Recover interrupted write to {label}?"),
            )?;
            Ok(!cancelled)
        });
        if cancelled {
            return Ok(5);
        }
        if let Err(e) = result {
            entry.error = Some(e.to_string())
        }
    }
    if !dry && entries.iter().any(|e| e.selected && e.error.is_none()) {
        let mut terminal = io::stderr().lock();
        for e in entries.iter().filter(|e| e.selected) {
            writeln!(terminal, "{}", e.label())?;
            if let Some(error) = &e.error {
                writeln!(terminal, "  Blocked: {error}")?
            } else {
                for path in &e.edits {
                    writeln!(terminal, "  Discard edits: {path}")?
                }
            }
        }
        if !confirmation::confirm(&mut terminal, "Clean the selected, unblocked destinations?")? {
            return Ok(5);
        }
    }
    let mut status = 0;
    for e in &mut entries {
        if !dry
            && e.selected
            && e.error.is_none()
            && let Err(error) = e.apply(root)
        {
            e.error = Some(error.to_string())
        }
        if let Some(error) = &e.error {
            let msg = format!("{}: {error}", e.destination.display());
            if e.selected {
                report.error(pdx_project::CommandCode::OutputFailed, msg);
                status = 4;
            } else {
                report.warning("output-unavailable", msg);
            }
        }
        if !report.is_json() && (dry || e.selected) {
            let mut lines = vec![format!(
                "[{}] {}",
                if e.selected { "x" } else { " " },
                e.label()
            )];
            for path in &e.edits {
                lines.push(format!("  Edited: {path}"));
            }
            if dry {
                for path in &e.remove {
                    lines.push(format!("  Remove: {path}"));
                }
            }
            for path in &e.keep {
                lines.push(format!("  Keep: {path}"));
            }
            report.info("clean", lines.join("\n"));
        }
    }
    report.cleanup = Some(json!({"destinations":entries,"dry_run":dry}));
    Ok(status)
}

pub fn clean(root: &Path, dry: bool, discard: bool, report: &mut Report) -> u8 {
    if !dry && !confirmation::interactive() {
        report.error(
            pdx_project::CommandCode::InvalidArguments,
            "clean requires a terminal on stdin and stderr. Use --dry-run to preview.".into(),
        );
        return 2;
    }
    run(root, dry, discard, report).unwrap_or_else(|e| {
        report.error(pdx_project::CommandCode::InvalidProject, e.to_string());
        2
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(root: &Path) -> Entry {
        let dest = Destination::open(root, &root.join("release")).unwrap();
        dest.write(root, super::super::tests::render("echo"), false, None)
            .unwrap();
        Entry::new(dest.path, "build", &root.join("out"))
    }

    #[test]
    fn clean_checks_approved_bytes_and_preserves_author_files() {
        let project = tempfile::tempdir().unwrap();
        let root = project.path();
        let mut entry = fixture(root);
        let edited = entry.destination.join("kept.txt");
        let author = entry.destination.join("events/author.txt");
        fs::write(&edited, "edit").unwrap();
        fs::write(&author, "keep").unwrap();
        fs::create_dir(entry.destination.join("empty")).unwrap();
        entry.inspect(root, true, || Ok(false)).unwrap();
        fs::write(&edited, "new edit").unwrap();
        assert!(entry.apply(root).is_err());
        assert!(entry.destination.join("descriptor.mod").exists());
        let mut retry = Entry::new(entry.destination, "build", &root.join("out"));
        retry.inspect(root, true, || Ok(false)).unwrap();
        retry.apply(root).unwrap();
        assert_eq!(fs::read(author).unwrap(), b"keep");
        assert!(!edited.exists());
        assert!(retry.destination.join("empty").is_dir());
        assert!(!pdx_project::record_path(root, &retry.destination).exists());
    }

    #[test]
    fn missing_volume_keeps_record_but_deleted_tree_is_forgotten() {
        let project = tempfile::tempdir().unwrap();
        let root = project.path();
        let mut entry = fixture(root);
        let record = pdx_project::record_path(root, &entry.destination);
        fs::remove_dir_all(&entry.destination).unwrap();
        let work = root.join(".pdx-write");
        fs::rename(&work, root.join("offline")).unwrap();
        assert!(entry.inspect(root, false, || Ok(false)).is_err());
        assert!(record.exists());
        assert!(!work.exists());
        fs::rename(root.join("offline"), work).unwrap();
        entry.inspect(root, false, || Ok(false)).unwrap();
        entry.apply(root).unwrap();
        assert!(!record.exists());
        assert!(!entry.destination.exists());
    }

    #[test]
    fn identical_files_from_a_new_owner_are_protected() {
        let first = tempfile::tempdir().unwrap();
        let second = tempfile::tempdir().unwrap();
        let mut entry = fixture(first.path());
        fs::remove_dir_all(&entry.destination).unwrap();
        let dest = Destination::open(second.path(), &entry.destination).unwrap();
        dest.write(
            second.path(),
            super::super::tests::render("echo"),
            false,
            None,
        )
        .unwrap();
        drop(dest);
        assert!(entry.inspect(first.path(), true, || Ok(false)).is_err());
        assert!(entry.destination.join("descriptor.mod").exists());
    }

    fn interrupt_clean(root: &Path) -> Entry {
        let mut entry = fixture(root);
        entry.inspect(root, false, || Ok(false)).unwrap();
        let target = entry.open(root, Access::Clean).unwrap();
        let stopped = std::panic::catch_unwind(|| {
            target
                .commit(
                    root,
                    Input::Clean(&entry.build_id),
                    true,
                    None,
                    &mut |step| {
                        assert_ne!(step, "commit output");
                        Ok(())
                    },
                )
                .unwrap();
        });
        assert!(stopped.is_err());
        drop(target);
        entry
    }

    #[test]
    fn retry_clean_recovers_before_removing_output() {
        let project = tempfile::tempdir().unwrap();
        let root = project.path();
        let interrupted = interrupt_clean(root);
        let mut retry = Entry::new(interrupted.destination, "build", &root.join("out"));
        assert!(retry.inspect(root, false, || Ok(false)).is_err());
        assert!(Destination::pending(&retry.destination));
        retry.inspect(root, false, || Ok(true)).unwrap();
        retry.apply(root).unwrap();
        assert!(!retry.destination.exists());
        assert!(!pdx_project::record_path(root, &retry.destination).exists());
    }

    #[test]
    fn interrupted_clean_restores_files_and_inventory() {
        let project = tempfile::tempdir().unwrap();
        let root = project.path();
        let entry = interrupt_clean(root);
        let recovered = Destination::open(root, &entry.destination).unwrap();
        assert!(recovered.recovered);
        let record = recovered.previous_record().unwrap().unwrap();
        assert_eq!(record.build_id, entry.build_id);
        for path in record.files.keys() {
            assert!(entry.destination.join(path).is_file());
        }
    }
}

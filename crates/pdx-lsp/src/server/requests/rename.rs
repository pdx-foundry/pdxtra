use super::*;
use pdx_project::{CheckLoader, CheckMode};
use std::{collections::BTreeMap, sync::Arc};

pub(super) fn refuse(id: RequestId, message: &str) -> Response {
    Response::new_err(id, ErrorCode::RequestFailed as i32, message.into())
}

pub(super) struct Snapshot {
    plain: bool,
    open: BTreeMap<PathBuf, (i32, Arc<str>)>,
}

impl Snapshot {
    pub fn new(session: &Session) -> Self {
        Self {
            plain: session.plain_files,
            open: session
                .open
                .iter()
                .map(|(path, (version, _))| (path.clone(), (*version, session.text(path).unwrap())))
                .collect(),
        }
    }

    pub fn check(
        &self,
        sources: &Sources,
        db: &Database,
        project: Project,
        path: &Path,
        position: Position,
        new: Option<&str>,
    ) -> Result<Value> {
        let file = sources
            .file(db, project, path)
            .ok_or("Select a project source, outside generated output")?;
        if !self.plain
            && project
                .files(db)
                .iter()
                .any(|f| f.path(db).extension().is_none_or(|e| e != "pdx"))
        {
            return Err(
                "Enable plain game files to synchronize all project buffers before renaming".into(),
            );
        }
        let doc = sources.document(db, file);
        let offset = doc.cursor(position)?;
        let plan = pdx_analysis::rename_at(db, project, file.path(db), offset, new)?;
        let root = &sources.workspace.root;
        self.verify_inputs(root, db, project)?;
        let mut changes = Vec::new();
        for group in plan.locations.chunk_by(|a, b| a.path == b.path) {
            db.unwind_if_revision_cancelled();
            let path = &group[0].path;
            let absolute = root.join(path);
            let relative = absolute.strip_prefix(root)?;
            if !pdx_project::is_source_path(db, project, root, relative)
                || absolute.canonicalize()? != absolute
                || !writable(&absolute)?
                || project
                    .libraries(db)
                    .filter_map(|lib| lib.sources.as_ref())
                    .any(|provider| absolute.starts_with(&provider.root))
            {
                return Err(
                    format!("Not a writable project source: {}", relative.display()).into(),
                );
            }
            if let Some(new) = new {
                let file = sources
                    .file(db, project, path)
                    .ok_or("An affected source is unavailable")?;
                let document = sources.document(db, file);
                let edits: Vec<_> = group
                    .iter()
                    .map(|loc| {
                        json!({
                            "range": document.range(&loc.range), "newText": new
                        })
                    })
                    .collect();
                // LSP requires null for a closed document at its saved revision.
                let version = self.open.get(relative).map(|(version, _)| *version);
                changes.push(json!({
                    "textDocument": {"uri":sources.uri(path)?, "version":version},
                    "edits": edits
                }));
            }
        }
        Ok(if new.is_some() {
            json!({"documentChanges":changes})
        } else {
            json!(doc.range(&plan.selection))
        })
    }

    // Providers live outside the project watcher. Check the selected installation,
    // dependencies, outputs and disk membership even on a navigation cache hit.
    fn verify_inputs(&self, root: &Path, db: &Database, project: Project) -> Result<()> {
        let overlay = |name| self.open.get(Path::new(name)).map(|(_, text)| text.clone());
        let mut loader = CheckLoader {
            manifest: overlay("pdx.toml"),
            descriptor: overlay("descriptor.mod"),
        };
        // Provider loading uses independent Salsa databases. It cannot run on
        // the thread with the editor snapshot attached.
        let directory = root.to_owned();
        let (send, result) = crossbeam_channel::bounded(1);
        std::thread::spawn(move || {
            let fresh = Database::default();
            let current = loader.load(&fresh, &directory, None, CheckMode::Editor, false, |_| {});
            let _ = send.send((fresh, current));
        });
        let (fresh, current) = loop {
            db.unwind_if_revision_cancelled();
            match result.recv_timeout(Duration::from_millis(20)) {
                Ok(result) => break result,
                Err(crossbeam_channel::RecvTimeoutError::Timeout) => continue,
                Err(_) => return Err("Project verification failed".into()),
            }
        };
        let current =
            current.map_err(|_| "Cannot verify the current project and its dependencies")?;
        if *current.missing_dependency(&fresh)
            || current.vanilla(&fresh) != project.vanilla(db)
            || current.dependencies(&fresh) != project.dependencies(db)
            || current.rules(&fresh).source_fingerprint != project.rules(db).source_fingerprint
            || current.entry(&fresh) != project.entry(db)
            || current.outputs(&fresh) != project.outputs(db)
            || current.exclude(&fresh) != project.exclude(db)
        {
            return Err(
                "Project configuration or providers changed. Reload before renaming".into(),
            );
        }
        let files: BTreeMap<_, _> = current
            .files(&fresh)
            .iter()
            .map(|file| (file.path(&fresh), file))
            .collect();
        if files.len() != project.files(db).len() {
            return Err("Project files changed during rename".into());
        }
        for file in project.files(db) {
            let path = file.path(db);
            let disk = files
                .get(path)
                .ok_or("Project sources changed during rename")?;
            let relative = path.strip_prefix(root).unwrap_or(path);
            let current = self
                .open
                .get(relative)
                .map_or_else(|| disk.text(&fresh), |(_, text)| text);
            if file.text(db) != current || *disk.unreadable(&fresh) {
                return Err(format!("Source changed during rename: {}", relative.display()).into());
            }
        }
        Ok(())
    }
}

// Opening without create or truncate checks the effective user and ACLs.
// A hard link could also be an installed file or a second project document.
fn writable(path: &Path) -> std::io::Result<bool> {
    let metadata = path.metadata()?;
    #[cfg(unix)]
    if std::os::unix::fs::MetadataExt::nlink(&metadata) != 1 {
        return Ok(false);
    }
    Ok(metadata.is_file()
        && !metadata.permissions().readonly()
        && std::fs::File::options().write(true).open(path).is_ok())
}

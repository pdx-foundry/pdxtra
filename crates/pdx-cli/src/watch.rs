use crate::{Command, Engine, Report};
use notify::{RecommendedWatcher, RecursiveMode, Watcher};
use pdx_project::{PreparedCheck, WatchInputs};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs, io,
    path::{Path, PathBuf},
    process::ExitCode,
    sync::mpsc::{self, Receiver, RecvTimeoutError},
    time::{Duration, SystemTime},
};

const QUIET: Duration = Duration::from_millis(100);
type Snapshot = BTreeMap<PathBuf, (SystemTime, u64)>;

enum Change {
    Stop,
    Reload,
    Files(BTreeSet<PathBuf>),
}

pub struct Session {
    watcher: RecommendedWatcher,
    events: Receiver<Option<notify::Result<notify::Event>>>,
    dependencies: BTreeSet<PathBuf>,
    configured: Vec<PathBuf>,
    inputs: Option<WatchInputs>,
    files: Snapshot,
}

impl Session {
    fn start(root: &Path) -> io::Result<Self> {
        let (tx, events) = mpsc::channel();
        let stop = tx.clone();
        ctrlc::set_handler(move || {
            let _ = stop.send(None);
        })
        .map_err(io::Error::other)?;
        let mut watcher = notify::recommended_watcher(move |event| {
            let _ = tx.send(Some(event));
        })
        .map_err(io::Error::other)?;
        watcher
            .watch(root, RecursiveMode::Recursive)
            .map_err(io::Error::other)?;
        let mut session = Self {
            watcher,
            events,
            dependencies: BTreeSet::new(),
            configured: vec![],
            inputs: None,
            files: Snapshot::new(),
        };
        session.files = session.snapshot(root)?;
        Ok(session)
    }

    // Subscribe before loading providers so saves during analysis remain queued.
    pub fn prepare(
        &mut self,
        root: &Path,
        prepared: &PreparedCheck,
        deployment: Option<&Path>,
    ) -> io::Result<()> {
        if self.inputs.is_some() {
            return Ok(());
        }
        self.configured = prepared.selection().path_dependencies(root).collect();
        let deps = self.available_dependencies();
        for path in self.dependencies.difference(&deps) {
            if !path.starts_with(root) {
                let _ = self.watcher.unwatch(path);
            }
        }
        for path in deps.difference(&self.dependencies) {
            if !path.starts_with(root) {
                self.watcher
                    .watch(path, RecursiveMode::Recursive)
                    .map_err(io::Error::other)?;
            }
        }
        self.dependencies = deps;
        self.inputs = Some(prepared.watch_inputs(root, deployment));
        let mut files = self.snapshot(root)?;
        // Keep the manifest stamp from before prepare, even if saved during it.
        files.remove(Path::new("pdx.toml"));
        if let Some(stamp) = self.files.get(Path::new("pdx.toml")) {
            files.insert("pdx.toml".into(), *stamp);
        }
        self.files = files;
        Ok(())
    }

    // Native backends can report a whole directory move, duplicate events, or
    // our own writes. Compare only the local inputs, never the large providers.
    fn snapshot(&self, root: &Path) -> io::Result<Snapshot> {
        let mut paths = match &self.inputs {
            Some(inputs) => inputs.files(root)?,
            None => vec![],
        };
        paths.extend([PathBuf::from("pdx.toml"), PathBuf::from("descriptor.mod")]);
        let mut files = Snapshot::new();
        for path in paths {
            match fs::metadata(root.join(&path)) {
                Ok(meta) => {
                    files.insert(path, (meta.modified()?, meta.len()));
                }
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                Err(e) => return Err(e),
            }
        }
        Ok(files)
    }

    fn available_dependencies(&self) -> BTreeSet<PathBuf> {
        self.configured
            .iter()
            .filter_map(|path| path.canonicalize().ok())
            .collect()
    }

    fn dependency_changed(&self, path: &Path) -> bool {
        self.dependencies.iter().any(|dep| {
            path.strip_prefix(dep).is_ok_and(|relative| {
                !relative.starts_with("out")
                    && !relative
                        .iter()
                        .any(|part| part.to_string_lossy().starts_with('.'))
            })
        })
    }

    fn next(&mut self, root: &Path) -> Change {
        let mut pending = false;
        let mut reload = false;
        loop {
            let timeout = if pending {
                QUIET
            } else {
                Duration::from_secs(1)
            };
            match self.events.recv_timeout(timeout) {
                Ok(None) | Err(RecvTimeoutError::Disconnected) => return Change::Stop,
                Ok(Some(Ok(event))) => {
                    if event.kind.is_access() {
                        continue;
                    }
                    pending = true;
                    reload |= event.need_rescan()
                        || event.paths.iter().any(|p| self.dependency_changed(p));
                    continue;
                }
                Ok(Some(Err(_))) => {
                    reload = true;
                }
                Err(RecvTimeoutError::Timeout) if !pending => {
                    if self.dependencies == self.available_dependencies() {
                        continue;
                    }
                    reload = true;
                }
                Err(RecvTimeoutError::Timeout) => {}
            }
            // A rename can invalidate a directory walk. Retry through the
            // normal load path, which reports persistent read failures.
            let Ok(files) = self.snapshot(root) else {
                self.inputs = None;
                return Change::Reload;
            };
            let changes: BTreeSet<_> = files
                .keys()
                .chain(self.files.keys())
                .filter(|p| files.get(*p) != self.files.get(*p))
                .cloned()
                .collect();
            self.files = files;
            if reload || changes.contains(Path::new("pdx.toml")) {
                self.inputs = None;
                self.files.retain(|path, _| {
                    path == Path::new("pdx.toml") || path == Path::new("descriptor.mod")
                });
                return Change::Reload;
            }
            if !changes.is_empty() {
                return Change::Files(changes);
            }
            pending = false;
        }
    }
}

pub fn run(command: &Command, root: &Path, json: bool) -> ExitCode {
    let mut engine = Engine::default();
    match Session::start(root) {
        Ok(session) => engine.watch = Some(session),
        Err(error) => return failed(json, error),
    }
    loop {
        let mut report = Report::new(json);
        let status = crate::run(command, root, &mut report, &mut engine);
        report.attempt(status);
        match engine.watch.as_mut().unwrap().next(root) {
            Change::Stop => return ExitCode::SUCCESS,
            Change::Files(paths)
                if engine.project.is_some_and(|project| {
                    paths.iter().all(|path| {
                        pdx_project::update_file(&mut engine.db, project, root, path, None).is_ok()
                    })
                }) =>
            {
                continue;
            }
            Change::Files(_) | Change::Reload => {}
        }
        // Full loads also handle read errors with the normal CLI diagnostics.
        engine.project = None;
        engine.db = Default::default();
    }
}

fn failed(json: bool, error: io::Error) -> ExitCode {
    let mut report = Report::new(json);
    report.error("watch-failed", error.to_string());
    report.finish(2)
}

use crate::{Command, Engine, Report};
use notify::{RecommendedWatcher, RecursiveMode, Watcher};
use pdx_project::PreparedCheck;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs, io,
    path::{Path, PathBuf},
    process::ExitCode,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, RecvTimeoutError},
    },
    time::{Duration, Instant, SystemTime},
};

const QUIET: Duration = Duration::from_millis(100);
type Snapshot = BTreeMap<PathBuf, Stamp>;

#[derive(PartialEq)]
struct Stamp {
    modified: SystemTime,
    len: u64,
    // FSEvents can deliver pre-subscription events. Detect replacements and
    // permission changes without treating stale notifications as new saves.
    #[cfg(unix)]
    identity: (u64, i64, i64),
}

impl Stamp {
    fn read(meta: &fs::Metadata) -> io::Result<Self> {
        #[cfg(unix)]
        use std::os::unix::fs::MetadataExt;
        Ok(Self {
            modified: meta.modified()?,
            len: meta.len(),
            #[cfg(unix)]
            identity: (meta.ino(), meta.ctime(), meta.ctime_nsec()),
        })
    }
}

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
    stopped: Arc<AtomicBool>,
    files: Snapshot,
}

impl Session {
    fn start(root: &Path, command: &Command) -> io::Result<Self> {
        let (tx, events) = mpsc::channel();
        let stopped = Arc::new(AtomicBool::new(false));
        let flag = stopped.clone();
        let stop = tx.clone();
        ctrlc::set_handler(move || {
            flag.store(true, Ordering::Release);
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
            stopped,
            files: Snapshot::new(),
        };
        session.files = Self::snapshot(root, command).unwrap_or_default();
        Ok(session)
    }

    // Subscribe before loading providers so saves during analysis remain queued.
    pub fn prepare(&mut self, root: &Path, prepared: &PreparedCheck) -> io::Result<()> {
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
        Ok(())
    }

    // Native backends can report a whole directory move, duplicate events, or
    // our own writes. Compare only the local inputs, never the large providers.
    fn snapshot(root: &Path, command: &Command) -> io::Result<Snapshot> {
        let (out, deployment) = match command {
            Command::Build { out, .. } => (out.as_deref(), None),
            Command::Deploy { deploy, .. } => (None, deploy.configured_path(root).ok()),
            _ => unreachable!(),
        };
        let mut paths = pdx_project::watch_files(root, out, deployment.as_deref())?;
        paths.extend([PathBuf::from("pdx.toml"), PathBuf::from("descriptor.mod")]);
        let mut files = Snapshot::new();
        for path in paths {
            match fs::metadata(root.join(&path)) {
                Ok(meta) => {
                    files.insert(path, Stamp::read(&meta)?);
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

    fn next(&mut self, root: &Path, command: &Command) -> Change {
        let mut pending = None;
        let mut notified = BTreeSet::new();
        let mut reload = false;
        loop {
            let timeout = if pending.is_some() {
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
                    let start = pending.get_or_insert_with(Instant::now);
                    if !cfg!(unix) {
                        notified.extend(
                            event
                                .paths
                                .iter()
                                .filter_map(|p| p.strip_prefix(root).ok().map(Path::to_owned)),
                        );
                    }
                    reload |= event.need_rescan()
                        || event.paths.iter().any(|p| self.dependency_changed(p));
                    if start.elapsed() < Duration::from_millis(500) {
                        continue;
                    }
                }
                Ok(Some(Err(_))) => {
                    reload = true;
                }
                Err(RecvTimeoutError::Timeout) if pending.is_none() => {
                    if self.dependencies == self.available_dependencies() {
                        continue;
                    }
                    reload = true;
                }
                Err(RecvTimeoutError::Timeout) => {}
            }
            // A rename can invalidate a directory walk. Retry through the
            // normal load path, which reports persistent read failures.
            let Ok(files) = Self::snapshot(root, command) else {
                return Change::Reload;
            };
            let changes: BTreeSet<_> = files
                .keys()
                .chain(self.files.keys())
                .filter(|p| files.get(*p) != self.files.get(*p) || notified.contains(*p))
                .cloned()
                .collect();
            // A removed input that still resolves to a file became a link or
            // a destination. update_file follows links, so rediscover instead.
            reload |= changes
                .iter()
                .any(|p| !files.contains_key(p) && root.join(p).is_file());
            self.files = files;
            if reload || changes.contains(Path::new("pdx.toml")) {
                return Change::Reload;
            }
            if !changes.is_empty() {
                return Change::Files(changes);
            }
            pending = None;
            notified.clear();
        }
    }
}

pub fn run(command: &Command, root: &Path, json: bool) -> ExitCode {
    let mut engine = Engine::default();
    match Session::start(root, command) {
        Ok(session) => engine.watch = Some(session),
        Err(error) => return failed(json, error),
    }
    while !engine
        .watch
        .as_ref()
        .unwrap()
        .stopped
        .load(Ordering::Acquire)
    {
        let mut report = Report::new(json);
        let status = crate::run(command, root, &mut report, &mut engine);
        report.attempt(status);
        match engine.watch.as_mut().unwrap().next(root, command) {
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
    ExitCode::SUCCESS
}

fn failed(json: bool, error: io::Error) -> ExitCode {
    let mut report = Report::new(json);
    report.error("watch-failed", error.to_string());
    report.finish(2)
}

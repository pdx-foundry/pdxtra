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
// inotify allocates a descriptor per directory, including ignored trees if
// asked to recurse. Other backends can subscribe to the whole project.
const INOTIFY: bool = cfg!(any(target_os = "linux", target_os = "android"));

#[derive(PartialEq, Eq)]
struct DirectoryId {
    #[cfg(unix)]
    device: u64,
    #[cfg(unix)]
    inode: u64,
    #[cfg(not(unix))]
    created: Option<SystemTime>,
}

impl DirectoryId {
    fn read(path: &Path) -> io::Result<Self> {
        #[cfg(unix)]
        use std::os::unix::fs::MetadataExt;
        let meta = path.metadata()?;
        Ok(Self {
            #[cfg(unix)]
            device: meta.dev(),
            #[cfg(unix)]
            inode: meta.ino(),
            #[cfg(not(unix))]
            created: meta.created().ok(),
        })
    }
}

type Directories = BTreeMap<PathBuf, DirectoryId>;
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
    directories: Directories,
    dependencies: Directories,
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
        if !INOTIFY {
            watcher
                .watch(root, RecursiveMode::Recursive)
                .map_err(io::Error::other)?;
        }
        let mut session = Self {
            watcher,
            events,
            directories: Directories::new(),
            dependencies: Directories::new(),
            configured: vec![],
            stopped,
            files: Snapshot::new(),
        };
        session.subscribe(root)?;
        // Let the first attempt report discovery errors and retry after a
        // save. A failed subscription would leave part of the tree unwatched.
        match session.snapshot(root, command) {
            Ok(files) => session.files = files,
            Err(error) if error.get_ref().is_some_and(|e| e.is::<notify::Error>()) => {
                return Err(error);
            }
            Err(_) => {}
        }
        Ok(session)
    }

    fn subscribe(&mut self, path: &Path) -> io::Result<()> {
        if INOTIFY && !self.directories.contains_key(path) {
            let id = DirectoryId::read(path)?;
            self.watcher
                .watch(path, RecursiveMode::NonRecursive)
                .map_err(io::Error::other)?;
            self.directories.insert(path.to_owned(), id);
        }
        Ok(())
    }

    // Subscribe before loading providers so saves during analysis remain queued.
    pub fn prepare(&mut self, root: &Path, prepared: &PreparedCheck) -> io::Result<()> {
        self.configured = prepared.selection().path_dependencies(root).collect();
        let deps = self.available_dependencies();
        for (path, id) in &self.dependencies {
            if !path.starts_with(root) && deps.get(path) != Some(id) {
                let _ = self.watcher.unwatch(path);
            }
        }
        for (path, id) in &deps {
            if !path.starts_with(root) && self.dependencies.get(path) != Some(id) {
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
    fn snapshot(&mut self, root: &Path, command: &Command) -> io::Result<Snapshot> {
        let (out, deployment) = match command {
            Command::Build { out, .. } => (out.as_deref(), None),
            Command::Deploy { deploy, .. } => (None, deploy.configured_path(root).ok()),
            _ => unreachable!(),
        };
        // Remove stale descriptors before a moved inode is registered at its
        // new name. Removing it afterwards could cancel the new watch.
        self.directories.retain(|path, id| {
            if DirectoryId::read(path).as_ref().ok() == Some(id) {
                return true;
            }
            let _ = self.watcher.unwatch(path);
            false
        });
        let mut visited = BTreeSet::new();
        let mut paths = pdx_project::watch_files(root, out, deployment.as_deref(), |dir| {
            if INOTIFY {
                self.subscribe(dir)?;
                visited.insert(dir.to_owned());
            }
            Ok(())
        })?;
        self.directories.retain(|path, _| {
            if visited.contains(path) {
                return true;
            }
            let _ = self.watcher.unwatch(path);
            false
        });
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

    fn available_dependencies(&self) -> Directories {
        self.configured
            .iter()
            .filter_map(|path| {
                let path = path.canonicalize().ok()?;
                let id = DirectoryId::read(&path).ok()?;
                Some((path, id))
            })
            .collect()
    }

    fn dependency_changed(&self, path: &Path) -> bool {
        self.dependencies.keys().any(|dep| {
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
            let Ok(files) = self.snapshot(root, command) else {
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
    report.error(pdx_project::CommandCode::WatchFailed, error.to_string());
    report.finish(2)
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;
    use serde_json::Value;

    #[test]
    fn watch_startup_failure() {
        let fixture =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/errors/watch-failed");
        let case: Value =
            serde_json::from_slice(&fs::read(fixture.join("case.json")).unwrap()).unwrap();
        // Signal handlers are process-wide. Exercise the real startup failure in
        // a separate process and capture its report without affecting other tests.
        if std::env::var_os("PDX_TEST_HANDLER_INSTALLED").is_some() {
            ctrlc::set_handler(|| {}).unwrap();
            let args = case["args"]
                .as_array()
                .unwrap()
                .iter()
                .map(|v| v.as_str().unwrap());
            let cli = crate::Cli::parse_from(std::iter::once("pdx").chain(args));
            let Command::Build {
                watch: true,
                options,
                ..
            } = &cli.command
            else {
                panic!("expected build --watch")
            };
            println!();
            let status = run(
                &cli.command,
                &std::env::current_dir().unwrap(),
                options.common.json,
            );
            assert_eq!(status, ExitCode::from(2));
            std::process::exit(2);
        }

        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        fs::copy(fixture.join("project/pdx.toml"), root.join("pdx.toml")).unwrap();
        let out = root.join("out");
        fs::create_dir(&out).unwrap();
        fs::write(out.join("author.txt"), "author").unwrap();
        let before = crate::snapshot::snapshot(&out);
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "watch::tests::watch_startup_failure",
                "--nocapture",
            ])
            .env("PDX_TEST_HANDLER_INSTALLED", "1")
            .current_dir(root)
            .output()
            .unwrap();
        assert_eq!(
            output.status.code(),
            Some(case["status"].as_i64().unwrap() as i32),
            "{output:?}"
        );
        let stdout = String::from_utf8(output.stdout).unwrap();
        let report = stdout.lines().find(|line| line.starts_with('{')).unwrap();
        assert_eq!(
            serde_json::from_str::<Value>(report).unwrap(),
            case["report"]
        );
        assert_eq!(before, crate::snapshot::snapshot(&out));
        assert!(!root.join(".pdx").exists());
    }
}

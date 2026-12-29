use flate2::read::MultiGzDecoder;
use pdx_project::{ConfigDiagnostic, RulePin};
use std::{
    env, fs,
    io::{self, Read},
    path::{Component, Path},
    sync::mpsc::{self, RecvTimeoutError},
    time::Duration,
};

const ARCHIVES: &str = "https://codeload.github.com/yeager-j/cwtools-stellaris-config/tar.gz";
const MAX_ARCHIVE_BYTES: u64 = 256 * 1024 * 1024;

/// Result of installing a selected revision into the shared store.
pub enum Install {
    Present,
    Installed,
    Rejected(Vec<ConfigDiagnostic>),
}

/// A single installation. Clones can interrupt a blocked HTTP read.
#[derive(Clone, Default)]
pub struct Installer {
    setup_timeout: Option<Duration>,
    state: std::sync::Arc<std::sync::Mutex<State>>,
}

#[derive(Default)]
enum State {
    #[default]
    Pending,
    Downloading(ureq::Agent),
    Cancelled,
}

// Unlink while still holding the lock. A waiter must reopen an unlinked file.
struct RevisionLock {
    _cleanup: tempfile::TempPath,
    _file: fs::File,
}

impl Installer {
    /// Bound DNS and TCP setup, which cannot be interrupted by HTTP shutdown.
    pub fn with_setup_timeout(timeout: Duration) -> Self {
        Self {
            setup_timeout: Some(timeout),
            ..Self::default()
        }
    }

    /// Interrupt this job through any clone. Publication already underway wins.
    pub fn cancel(&self) {
        let mut state = self.state.lock().unwrap();
        if let State::Downloading(agent) = std::mem::replace(&mut *state, State::Cancelled) {
            agent.shutdown();
        }
    }

    fn lock_unless_cancelled(&self) -> io::Result<std::sync::MutexGuard<'_, State>> {
        let state = self.state.lock().unwrap();
        if matches!(*state, State::Cancelled) {
            return Err(io::Error::other("Installation cancelled"));
        }
        Ok(state)
    }

    fn lock_revision(&self, path: &Path) -> io::Result<RevisionLock> {
        loop {
            drop(self.lock_unless_cancelled()?);
            let file = fs::File::options()
                .write(true)
                .create(true)
                .truncate(false)
                .open(path)?;
            match file.try_lock() {
                Ok(()) => {
                    // A previous owner may have removed its lock after our open.
                    #[cfg(unix)]
                    {
                        use std::os::unix::fs::MetadataExt;
                        if file.metadata()?.nlink() == 0 {
                            continue;
                        }
                    }
                    return Ok(RevisionLock {
                        _cleanup: tempfile::TempPath::try_from_path(path)?,
                        _file: file,
                    });
                }
                Err(fs::TryLockError::WouldBlock) => {
                    drop(file);
                    std::thread::sleep(Duration::from_millis(50));
                }
                Err(fs::TryLockError::Error(error)) => return Err(error),
            }
        }
    }

    /// Install one pin. Cancellation returns an I/O error after staging is cleaned up.
    pub fn install(&self, pin: &RulePin) -> io::Result<Install> {
        if pin.directory.is_dir() {
            return Ok(Install::Present);
        }
        let store = pin.directory.parent().unwrap();
        fs::create_dir_all(store)?;

        // Projects share a store. Recheck after the previous installer publishes.
        let lock_path = store.join(format!(".{}.lock", pin.revision));
        let _lock = self.lock_revision(&lock_path)?;
        if pin.directory.is_dir() {
            return Ok(Install::Present);
        }
        if pin.directory.try_exists()? {
            return Err(io::Error::other("expected a revision directory"));
        }

        let stage = tempfile::tempdir_in(store)?;
        self.download(&pin.revision, stage.path())?;
        if let Err(mut errors) = pin.load(stage.path()) {
            for error in &mut errors {
                if let Ok(relative) = error.path.strip_prefix(stage.path()) {
                    error.path = relative.to_owned();
                }
            }
            return Ok(Install::Rejected(errors));
        }
        let _publish = self.lock_unless_cancelled()?;
        fs::rename(stage.path(), &pin.directory)?;
        Ok(Install::Installed)
    }

    fn download(&self, revision: &str, destination: &Path) -> io::Result<()> {
        let base = env::var("PDX_RULES_URL").unwrap_or_else(|_| ARCHIVES.into());
        let url = format!("{}/{revision}", base.trim_end_matches('/'));
        let seconds = env::var("PDX_RULES_TIMEOUT_SECS")
            .map_or(Ok(60), |s| s.parse::<u32>())
            .map_err(|_| io::Error::other("expected seconds in PDX_RULES_TIMEOUT_SECS"))?;
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .timeout_global(Some(Duration::from_secs(seconds.into())))
            .timeout_resolve(self.setup_timeout)
            .timeout_connect(self.setup_timeout)
            .max_redirects(0)
            .proxy(None)
            .user_agent("pdx")
            .build()
            .into();
        *self.lock_unless_cancelled()? = State::Downloading(agent.clone());
        // Windows can leave an HTTP read blocked after socket shutdown.
        // Only the installer owns the staging directory and revision lock.
        // The network thread can finish independently at the HTTP deadline.
        let (send, chunks) = mpsc::sync_channel(1);
        std::thread::Builder::new().spawn(move || {
            if let Err(error) = stream_archive(agent, url, &send) {
                let _ = send.send(Err(error));
            }
        })?;
        let body = Download {
            installer: self,
            chunks,
            current: Some(io::Cursor::default()),
        };
        extract(body, revision, destination)
    }
}

fn stream_archive(
    agent: ureq::Agent,
    url: String,
    send: &mpsc::SyncSender<io::Result<Vec<u8>>>,
) -> io::Result<()> {
    let response = agent.get(url).call().map_err(io::Error::other)?;
    if response.status() != 200 {
        return Err(io::Error::other(format!("HTTP {}", response.status())));
    }
    let mut body = response
        .into_body()
        .into_with_config()
        .limit(MAX_ARCHIVE_BYTES)
        .reader();
    loop {
        let mut chunk = vec![0; 64 * 1024];
        let count = body.read(&mut chunk)?;
        chunk.truncate(count);
        if send.send(Ok(chunk)).is_err() || count == 0 {
            return Ok(());
        }
    }
}

struct Download<'a> {
    installer: &'a Installer,
    chunks: mpsc::Receiver<io::Result<Vec<u8>>>,
    current: Option<io::Cursor<Vec<u8>>>,
}

impl Read for Download<'_> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        loop {
            drop(self.installer.lock_unless_cancelled()?);
            let Some(current) = &mut self.current else {
                return Ok(0);
            };
            let count = current.read(buffer)?;
            if count != 0 || buffer.is_empty() {
                return Ok(count);
            }
            match self.chunks.recv_timeout(Duration::from_millis(50)) {
                Ok(chunk) => {
                    let bytes = chunk?;
                    self.current = (!bytes.is_empty()).then(|| io::Cursor::new(bytes));
                }
                Err(RecvTimeoutError::Timeout) => continue,
                Err(RecvTimeoutError::Disconnected) => {
                    return Err(io::Error::other("Download stopped"));
                }
            }
        }
    }
}

fn extract(body: impl Read, revision: &str, destination: &Path) -> io::Result<()> {
    let prefix = format!("cwtools-stellaris-config-{revision}");
    let decoded = MultiGzDecoder::new(body).take(MAX_ARCHIVE_BYTES + 1);
    let mut archive = tar::Archive::new(decoded);
    for entry in archive.entries()? {
        let mut entry = entry?;
        let kind = entry.header().entry_type();
        if kind.is_pax_global_extensions() {
            continue;
        }
        let path = entry.path()?;
        let Some(relative) = rule_path(&path, &prefix)? else {
            continue;
        };
        let target = destination.join(relative);
        if kind.is_dir() {
            fs::create_dir_all(target)?;
        } else if kind.is_file() {
            fs::create_dir_all(target.parent().unwrap())?;
            let mut file = fs::File::create_new(target)?;
            if io::copy(&mut entry, &mut file)? != entry.size() {
                return Err(io::Error::other("incomplete rule archive entry"));
            }
        } else {
            return Err(io::Error::other(
                "unexpected link or special file in rule archive",
            ));
        }
    }

    // The tar reader stops at the first zero block or EOF. Require the second
    // block, then check the padding and gzip trailer before publishing.
    let mut decoded = archive.into_inner();
    let mut buffer = [0; 8192];
    let mut padding = 0;
    loop {
        let count = decoded.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        if buffer[..count].iter().any(|&byte| byte != 0) {
            return Err(io::Error::other("unexpected data after the rule archive"));
        }
        padding += count;
    }
    if padding < 512 || !padding.is_multiple_of(512) {
        return Err(io::Error::other("incomplete rule archive"));
    }
    if decoded.limit() == 0 {
        return Err(io::Error::other("rule archive is too large"));
    }
    if !destination.join(RulePin::SCRIPT_DOCS).is_dir() {
        return Err(io::Error::other("missing script-docs in rule archive"));
    }
    Ok(())
}

fn rule_path<'a>(path: &'a Path, prefix: &str) -> io::Result<Option<&'a Path>> {
    let relative = path
        .strip_prefix(prefix)
        .map_err(|_| io::Error::other("unexpected rule archive revision"))?;
    if !relative.starts_with(RulePin::CONFIG) && !relative.starts_with(RulePin::SCRIPT_DOCS) {
        return Ok(None);
    }
    if !relative.components().all(
        |part| matches!(part, Component::Normal(name) if name.to_str().is_some_and(portable_name)),
    ) {
        return Err(io::Error::other("unsafe rule archive path"));
    }
    Ok(Some(relative))
}

// Windows can trim trailing dots and spaces or interpret a name as a device.
fn portable_name(name: &str) -> bool {
    if name.ends_with(['.', ' ']) || name.contains([':', '\\']) {
        return false;
    }
    let stem = name
        .split('.')
        .next()
        .unwrap()
        .trim_end()
        .to_ascii_uppercase();
    if matches!(
        stem.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) {
        return false;
    }
    !matches!(
        stem.strip_prefix("COM")
            .or_else(|| stem.strip_prefix("LPT")),
        Some("1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³")
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cancellation_does_not_wait_for_the_network_thread() {
        let installer = Installer::default();
        let (sender, chunks) = mpsc::sync_channel(0);
        let (done, result) = mpsc::channel();
        let reader = installer.clone();
        let worker = std::thread::spawn(move || {
            let mut body = Download {
                installer: &reader,
                chunks,
                current: Some(io::Cursor::default()),
            };
            done.send(body.read_exact(&mut [0; 2])).unwrap();
        });
        sender.send(Ok(vec![1])).unwrap();
        installer.cancel();
        let error = result
            .recv_timeout(Duration::from_secs(2))
            .unwrap()
            .unwrap_err();
        assert_eq!(error.to_string(), "Installation cancelled");
        drop(sender);
        worker.join().unwrap();
    }

    #[test]
    fn cancelled_waiter_leaves_the_owner_lock_intact() {
        let store = tempfile::tempdir().unwrap();
        let path = store.path().join(".pin.lock");
        let owner = Installer::default().lock_revision(&path).unwrap();
        let waiter = Installer::default();
        waiter.cancel();
        assert!(waiter.lock_revision(&path).is_err());
        assert!(path.exists());
        drop(owner);
        let retry = Installer::default().lock_revision(&path).unwrap();
        assert!(
            fs::File::options()
                .write(true)
                .open(&path)
                .unwrap()
                .try_lock()
                .is_err()
        );
        drop(retry);
        assert!(!path.exists());
    }

    #[test]
    fn archive_paths_stay_under_the_selected_revision() {
        for path in [
            "root/config/../../outside",
            "root/config/..\\outside",
            "root/script-docs/D:/outside",
            "root/config/hidden.cwt.",
            "root/config/hidden.cwt ",
            "root/config/aux.cwt",
            "root/config/COM1.txt",
            "/root/config/outside",
        ] {
            assert!(rule_path(Path::new(path), "root").is_err(), "{path}");
        }
        assert!(
            rule_path(Path::new("root/config-backup/file"), "root")
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn archive_links_are_never_followed() {
        use flate2::{Compression, write::GzEncoder};
        let mut tar = tar::Builder::new(GzEncoder::new(Vec::new(), Compression::fast()));
        let mut link = tar::Header::new_gnu();
        link.set_entry_type(tar::EntryType::Symlink);
        link.set_size(0);
        tar.append_link(&mut link, "cwtools-stellaris-config-test/config", "..")
            .unwrap();
        let bytes = tar.into_inner().unwrap().finish().unwrap();
        let stage = tempfile::tempdir().unwrap();
        let error = extract(bytes.as_slice(), "test", stage.path()).unwrap_err();
        assert!(error.to_string().contains("link"));
        assert_eq!(fs::read_dir(stage.path()).unwrap().count(), 0);
    }
}

use crate::report::Report;
use flate2::read::MultiGzDecoder;
use pdx_project::{ConfigDiagnostic, RulePin};
use std::{
    env, fs,
    io::{self, Read},
    path::{Component, Path},
    time::Duration,
};

const ARCHIVES: &str = "https://codeload.github.com/yeager-j/cwtools-stellaris-config/tar.gz";
const MAX_ARCHIVE_BYTES: u64 = 256 * 1024 * 1024;

/// Install the project's missing rule pin without analyzing game or mod files.
pub fn rules(root: &Path, report: &mut Report) -> u8 {
    let pin = match pdx_project::rule_pin(root) {
        Ok(Some(pin)) => pin,
        Ok(None) => {
            report.info("rules-unpinned", "No rule revision is pinned.".into());
            return 0;
        }
        Err(errors) => {
            for error in errors {
                report.config_diagnostic(root, error);
            }
            return 2;
        }
    };
    let revision = &pin.revision;
    match install(&pin) {
        Ok(Install::Present) => report.info(
            "rules-present",
            format!("Rule revision {revision} is already installed."),
        ),
        Ok(Install::Installed) => report.info(
            "rules-installed",
            format!("Installed rule revision {revision}."),
        ),
        Ok(Install::Rejected(errors)) => {
            for error in errors {
                report.config_diagnostic(root, error);
            }
            return 4;
        }
        Err(error) => {
            report.error(
                "install-failed",
                format!("Cannot install rule revision {revision}: {error}"),
            );
            return 4;
        }
    }
    0
}

enum Install {
    Present,
    Installed,
    Rejected(Vec<ConfigDiagnostic>),
}

fn install(pin: &RulePin) -> io::Result<Install> {
    if pin.directory.is_dir() {
        return Ok(Install::Present);
    }
    let store = pin.directory.parent().unwrap();
    fs::create_dir_all(store)?;

    // Projects share a store. Recheck after the previous installer publishes.
    let lock_path = store.join(format!(".{}.lock", pin.revision));
    let (lock, _cleanup) = match fs::File::create_new(&lock_path) {
        Ok(file) => (file, Some(tempfile::TempPath::try_from_path(lock_path)?)),
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
            match fs::File::options().write(true).open(&lock_path) {
                Ok(file) => (file, None),
                Err(_) if pin.directory.is_dir() => return Ok(Install::Present),
                Err(e) => return Err(e),
            }
        }
        Err(e) => return Err(e),
    };
    lock.lock()?;
    if pin.directory.is_dir() {
        return Ok(Install::Present);
    }
    if pin.directory.try_exists()? {
        return Err(io::Error::other("expected a revision directory"));
    }

    let stage = tempfile::tempdir_in(store)?;
    download(&pin.revision, stage.path())?;
    if let Err(mut errors) = pin.load(stage.path()) {
        for error in &mut errors {
            if let Ok(relative) = error.path.strip_prefix(stage.path()) {
                error.path = relative.to_owned();
            }
        }
        return Ok(Install::Rejected(errors));
    }
    fs::rename(stage.path(), &pin.directory)?;
    Ok(Install::Installed)
}

fn download(revision: &str, destination: &Path) -> io::Result<()> {
    let base = env::var("PDX_RULES_URL").unwrap_or_else(|_| ARCHIVES.into());
    let url = format!("{}/{revision}", base.trim_end_matches('/'));
    let seconds = env::var("PDX_RULES_TIMEOUT_SECS")
        .map_or(Ok(60), |s| s.parse::<u32>())
        .map_err(|_| io::Error::other("expected seconds in PDX_RULES_TIMEOUT_SECS"))?;
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(seconds.into())))
        .max_redirects(0)
        .proxy(None)
        .user_agent("pdx")
        .build()
        .into();
    let response = agent.get(url).call().map_err(io::Error::other)?;
    if response.status() != 200 {
        return Err(io::Error::other(format!("HTTP {}", response.status())));
    }

    let body = response
        .into_body()
        .into_with_config()
        .limit(MAX_ARCHIVE_BYTES)
        .reader();
    extract(body, revision, destination)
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

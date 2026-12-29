mod cache;

use std::{env, fs, io, path::PathBuf, sync::Arc};

use pdx_analysis::{Database, Facts, InlineScripts, Project, facts, inline_scripts};
use pdx_rules::Rules;

use crate::rules::version_number;

/// The installed game identified by its launcher settings.
pub struct Installation {
    /// Directory containing launcher-settings.json.
    pub root: PathBuf,
    /// Complete launcher version including the release name and checksum.
    pub label: String,
    /// Numeric game version without a leading v.
    pub version: String,
    /// Game checksum, preserving leading zeroes.
    pub checksum: String,
}

/// Inputs retained after dropping the game's analysis database.
#[derive(Clone)]
pub struct Vanilla {
    pub(crate) facts: Arc<Facts>,
    pub(crate) scripts: InlineScripts,
}

impl Installation {
    /// Resolve the launcher user data directory independently of vanilla analysis.
    pub fn mod_dir() -> io::Result<PathBuf> {
        let root = game_path().map_err(io::Error::other)?;
        let settings: serde_json::Value =
            serde_json::from_slice(&fs::read(root.join("launcher-settings.json"))?)?;
        let raw = settings["gameDataPath"].as_str().unwrap_or_default();
        let path = if let Some(rest) = raw.strip_prefix("~/") {
            env::home_dir().map(|home| home.join(rest))
        } else if let Some(rest) = raw.strip_prefix("%USER_DOCUMENTS%/") {
            documents().map(|dir| dir.join(rest))
        } else if let Some(rest) = raw.strip_prefix("%XDG_DATA_HOME%/") {
            env::var_os("XDG_DATA_HOME")
                .map(PathBuf::from)
                .filter(|p| p.is_absolute())
                .or_else(|| env::home_dir().map(|home| home.join(".local/share")))
                .map(|dir| dir.join(rest))
        } else {
            Some(PathBuf::from(raw))
        };
        path.filter(|p| p.is_absolute())
            .map(|p| p.join("mod"))
            .ok_or_else(|| io::Error::other("Cannot resolve gameDataPath"))
    }

    /// Use STELLARIS_PATH exclusively when set, otherwise the default Steam library.
    pub fn find() -> io::Result<Self> {
        let root = game_path().map_err(io::Error::other)?;
        let launcher = root.join("launcher-settings.json");
        let source = fs::read_to_string(&launcher).map_err(|e| {
            let message = format!(
                "No Stellaris installation found. Searched {} ({e}). Set STELLARIS_PATH to the Stellaris directory containing launcher-settings.json.",
                launcher.display()
            );
            io::Error::new(e.kind(), message)
        })?;
        let settings: serde_json::Value = serde_json::from_str(&source).map_err(|_| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!("Invalid Stellaris settings at {}", launcher.display()),
            )
        })?;
        let (label, version, checksum) = settings["version"]
            .as_str()
            .and_then(parse_label)
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!(
                        "Missing Stellaris version or checksum at {}",
                        launcher.display()
                    ),
                )
            })?;
        Ok(Self {
            root,
            label: label.into(),
            version: version.into(),
            checksum: checksum.into(),
        })
    }

    /// Reuse the user's cached vanilla inputs, or derive them from this installation.
    /// Pass the version of the calling tool and retain the result for the project session.
    /// Cache failures are ignored. Errors reading the installation are returned.
    pub fn load_vanilla(
        &self,
        selection: &crate::Selection,
        tool_version: &str,
    ) -> io::Result<Vanilla> {
        let Some(home) = env::home_dir().filter(|home| home.is_absolute()) else {
            return self.analyze(selection.base_rules.clone());
        };
        cache::load(&home, self, selection, tool_version, |paths| {
            self.analyze_files(selection.base_rules.clone(), paths)
        })
    }

    /// Extract declarations and inline bodies without reading or writing the cache.
    pub fn analyze(&self, rules: Arc<Rules>) -> io::Result<Vanilla> {
        let paths = crate::project_paths(&self.root, &rules, None)?;
        self.analyze_files(rules, paths)
    }

    fn analyze_files(&self, rules: Arc<Rules>, paths: crate::ProjectPaths) -> io::Result<Vanilla> {
        let db = Database::default();
        let files = external_files(&db, &self.root, paths.scripts)?;
        let project = Project::builder("src/mod.pdx".into(), files, rules)
            .inventory(paths.inventory)
            .complete(true)
            .new(&db);
        Ok(Vanilla {
            facts: Arc::new(provider_facts(&db, project, &self.root)),
            scripts: inline_scripts(&db, project),
        })
    }
}

pub(super) fn provider_facts(db: &Database, project: Project, root: &std::path::Path) -> Facts {
    let mut data = facts(db, project);
    data.sources = Some(pdx_analysis::SourceIndex {
        root: root.to_owned(),
        hashes: project
            .files(db)
            .iter()
            .map(|file| {
                (
                    file.path(db).clone(),
                    *blake3::hash(file.text(db).as_bytes()).as_bytes(),
                )
            })
            .collect(),
        declarations: pdx_analysis::declaration_locations(db, project),
    });
    data
}

pub(super) fn external_files(
    db: &Database,
    root: &std::path::Path,
    paths: Vec<PathBuf>,
) -> io::Result<Vec<pdx_analysis::File>> {
    // As in the corpus, unreadable encodings contribute no declarations.
    let mut files = Vec::with_capacity(paths.len());
    for path in paths {
        if let Ok(text) = String::from_utf8(fs::read(root.join(&path))?) {
            files.push(pdx_analysis::File::new(db, path, text.into()));
        }
    }
    Ok(files)
}

fn parse_label(label: &str) -> Option<(&str, &str, &str)> {
    let (release, checksum) = label.trim().strip_suffix(')')?.rsplit_once('(')?;
    let version = release
        .split_whitespace()
        .next_back()?
        .trim_start_matches('v');
    version_number(version)?;
    let checksum = checksum.trim();
    (!checksum.is_empty()).then_some((label, version, checksum))
}

pub(crate) fn game_path() -> Result<PathBuf, String> {
    if let Some(path) = env::var_os("STELLARIS_PATH") {
        return Ok(PathBuf::from(path));
    }
    Ok(default_steam()?.join("steamapps/common/Stellaris"))
}

pub(super) fn default_steam() -> Result<PathBuf, String> {
    #[cfg(windows)]
    let steam = env::var_os("ProgramFiles(x86)")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\Program Files (x86)"))
        .join("Steam");
    #[cfg(not(windows))]
    let steam = {
        let home = env::home_dir().ok_or("Cannot locate Steam. Set STELLARIS_PATH.")?;
        if cfg!(target_os = "macos") {
            home.join("Library/Application Support/Steam")
        } else {
            home.join(".local/share/Steam")
        }
    };
    Ok(steam)
}

#[cfg(not(windows))]
fn documents() -> Option<PathBuf> {
    env::home_dir().map(|home| home.join("Documents"))
}

#[cfg(windows)]
fn documents() -> Option<PathBuf> {
    use std::{ffi::OsString, os::windows::ffi::OsStringExt};
    use windows_sys::Win32::UI::Shell::{CSIDL_PERSONAL, SHGetFolderPathW};
    let mut buf = [0u16; 260];
    // SHGetFolderPathW writes at most MAX_PATH units, including the terminator.
    let status = unsafe {
        SHGetFolderPathW(
            std::ptr::null_mut(),
            CSIDL_PERSONAL as i32,
            std::ptr::null_mut(),
            0,
            buf.as_mut_ptr(),
        )
    };
    if status != 0 {
        return None;
    }
    let len = buf.iter().position(|&c| c == 0)?;
    Some(OsString::from_wide(&buf[..len]).into())
}

/// Read only inputs from the selected provider, and only at their indexed revision.
/// Shared by definition navigation and consumers that need the original source text.
pub fn provider_source(facts: &Facts, relative: &std::path::Path) -> Option<(PathBuf, Arc<str>)> {
    let sources = facts.sources.as_ref()?;
    let expected = sources.hashes.get(relative)?;
    let root = sources.root.canonicalize().ok()?;
    let path = root.join(relative).canonicalize().ok()?;
    if !path.starts_with(root) {
        return None;
    }
    let text = fs::read_to_string(&path).ok()?;
    (blake3::hash(text.as_bytes()).as_bytes() == expected).then(|| (path, text.into()))
}

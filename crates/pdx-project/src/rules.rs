mod overrides;

use pdx_rules::Rules;
use pdxscript::script::{Mode, parse_syntax};
use std::{
    env, fs, io,
    ops::Range,
    path::{Path, PathBuf},
    sync::Arc,
};

pub struct Selection {
    pub(crate) layout: Layout,
    pub(crate) dependencies: Vec<crate::dependencies::Dependency>,
    /// Effective rules for this project, including its scope corrections.
    pub rules: Arc<Rules>,
    /// Manifest warnings that do not prevent analysis.
    pub warnings: Vec<ConfigDiagnostic>,
    /// The unmodified revision used to derive game and dependency facts.
    pub(crate) base_rules: Arc<Rules>,
    pub(crate) revision: String,
    version: Option<Version>,
}

/// A pdx.toml or CWT diagnostic with a half-open UTF-8 byte range and one-based line.
#[derive(Clone)]
pub struct ConfigDiagnostic {
    pub code: &'static str,
    pub warning: bool,
    /// A download is available only for an absent revision in the local store.
    pub missing_rule_revision: Option<String>,
    pub path: PathBuf,
    pub range: Range<usize>,
    pub line: usize,
    pub message: String,
}

/// A project's normalized revision and its location in the local rule store.
pub struct RulePin {
    /// Lowercase, full commit hash.
    pub revision: String,
    /// Absolute path to the revision, whether installed or missing.
    pub directory: PathBuf,
    location: ConfigDiagnostic,
}

type SpannedText = (Range<usize>, String);

fn pin(doc: &toml_edit::Document<&str>) -> Result<Option<SpannedText>, SpannedText> {
    let Some(item) = doc.get("rules") else {
        return Ok(None);
    };
    let table = item.as_table_like().ok_or_else(|| {
        (
            item.span().unwrap_or_default(),
            "Expected a [rules] table.".into(),
        )
    })?;
    for (key, value) in table.iter() {
        if !matches!(key, "revision" | "overrides") {
            let span = table
                .key(key)
                .and_then(|k| k.span())
                .or_else(|| value.span());
            return Err((
                span.unwrap_or_default(),
                format!("Unknown key '{key}' in [rules]."),
            ));
        }
    }
    let Some(item) = table.get("revision") else {
        return Ok(None);
    };
    let range = item.span().unwrap_or_default();
    let Some(hash) = item
        .as_str()
        .filter(|s| s.len() == 40 && s.bytes().all(|b| b.is_ascii_hexdigit()))
    else {
        return Err((
            range,
            "Expected a full 40-digit hexadecimal rule revision.".into(),
        ));
    };
    Ok(Some((range, hash.to_ascii_lowercase())))
}

pub(crate) fn store() -> Option<PathBuf> {
    env::var_os("PDX_RULES_DIR")
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .or_else(|| env::home_dir().map(|home| home.join(".pdx/rules")))
}

fn optional_file(path: &Path) -> io::Result<String> {
    match fs::read_to_string(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(String::new()),
        result => result,
    }
}

fn relative_path(value: &str) -> Option<PathBuf> {
    use std::path::Component;
    let mut path = PathBuf::new();
    for part in Path::new(value).components() {
        match part {
            Component::Normal(name) => path.push(name),
            Component::CurDir => continue,
            _ => return None,
        }
    }
    (!path.as_os_str().is_empty()).then_some(path)
}

#[derive(Default)]
pub(crate) struct Layout {
    pub entry: Option<PathBuf>,
    pub out_dir: Option<OutputSetting>,
    pub exclude: Vec<PathBuf>,
}

pub(crate) struct OutputSetting {
    pub path: PathBuf,
    pub range: Range<usize>,
    pub line: usize,
}

impl Layout {
    pub fn entry_path(&self) -> &Path {
        self.entry.as_deref().unwrap_or(Path::new("src/mod.pdx"))
    }

    pub fn source(&self) -> &Path {
        self.entry_path().parent().unwrap()
    }
}

struct Manifest {
    path: PathBuf,
    source: String,
}

impl Manifest {
    fn read(root: &Path, text: Option<&str>) -> Result<Self, Vec<ConfigDiagnostic>> {
        let path = root.join("pdx.toml");
        let source = text
            .map_or_else(|| optional_file(&path), |s| Ok(s.to_owned()))
            .map_err(|e| {
                vec![ConfigDiagnostic {
                    code: "invalid-rules",
                    warning: false,
                    missing_rule_revision: None,
                    path: path.clone(),
                    range: 0..0,
                    line: 1,
                    message: e.to_string(),
                }]
            })?;
        Ok(Self { path, source })
    }

    fn layout(&self, doc: &toml_edit::Document<&str>) -> Result<Layout, Vec<ConfigDiagnostic>> {
        let Some(project) = doc.get("project") else {
            return Ok(Layout::default());
        };
        let diagnostic = |span: Option<Range<usize>>, message: &str| {
            let range = span.unwrap_or_default();
            ConfigDiagnostic {
                code: "invalid-project",
                warning: false,
                missing_rule_revision: None,
                path: self.path.clone(),
                line: 1 + self.source[..range.start].matches('\n').count(),
                range,
                message: message.into(),
            }
        };
        let invalid = |span, message| vec![diagnostic(span, message)];
        let table = project
            .as_table_like()
            .ok_or_else(|| invalid(project.span(), "Expected a [project] table."))?;
        let mut layout = Layout::default();
        if let Some(item) = table.get("out_dir") {
            let message = "Expected [project] out_dir to be a nonempty directory path.";
            let value = item
                .as_str()
                .filter(|s| !s.trim().is_empty() && !s.contains('\0'))
                .ok_or_else(|| invalid(item.span(), message))?;
            let range = item.span().unwrap_or_default();
            layout.out_dir = Some(OutputSetting {
                path: value.into(),
                line: 1 + self.source[..range.start].matches('\n').count(),
                range,
            });
        }
        if let Some(item) = table.get("exclude") {
            let message = "Expected [project] exclude to be an array of project-relative file or directory paths.";
            let values = item
                .as_array()
                .ok_or_else(|| invalid(item.span(), message))?;
            for value in values {
                let path = value
                    .as_str()
                    .filter(|s| !s.contains(['\\', ':', '*', '?', '\0']))
                    .and_then(relative_path)
                    .ok_or_else(|| invalid(value.span(), message))?;
                layout.exclude.push(pdx_analysis::output_path_key(&path));
            }
        }
        let Some(item) = table.get("entry") else {
            return Ok(layout);
        };
        let invalid_entry = || {
            invalid(
                item.span(),
                "Expected [project] entry to be a project-relative .pdx path outside hidden directories and out/.",
            )
        };
        let path = item
            .as_str()
            .and_then(relative_path)
            .ok_or_else(invalid_entry)?;
        if path.extension().is_none_or(|ext| ext != "pdx")
            || path.ancestors().skip(1).any(crate::excluded_dir)
        {
            return Err(invalid_entry());
        }
        layout.entry = Some(path);
        Ok(layout)
    }

    fn resolve_rules(
        &self,
    ) -> Result<(toml_edit::Document<&str>, Option<RulePin>), Vec<ConfigDiagnostic>> {
        let diagnostic = |range: Range<usize>, message| ConfigDiagnostic {
            code: "invalid-rules",
            warning: false,
            missing_rule_revision: None,
            path: self.path.clone(),
            line: 1 + self.source.as_bytes()[..range.start]
                .iter()
                .filter(|&&b| b == b'\n')
                .count(),
            range,
            message,
        };
        let doc = toml_edit::Document::parse(self.source.as_str()).map_err(|e| {
            vec![diagnostic(
                e.span().unwrap_or_default(),
                e.message().to_owned(),
            )]
        })?;
        let Some((range, revision)) =
            pin(&doc).map_err(|(range, message)| vec![diagnostic(range, message)])?
        else {
            return Ok((doc, None));
        };
        let store = store().ok_or_else(|| {
            vec![diagnostic(
                range.clone(),
                "Cannot locate the rule store. Set PDX_RULES_DIR.".into(),
            )]
        })?;
        let directory = std::path::absolute(store.join(&revision))
            .map_err(|e| vec![diagnostic(range.clone(), e.to_string())])?;
        let pin = RulePin {
            revision,
            directory,
            location: diagnostic(range, String::new()),
        };
        Ok((doc, Some(pin)))
    }
}

pub(crate) fn layout(root: &Path) -> io::Result<Layout> {
    let source = optional_file(&root.join("pdx.toml"))?;
    let manifest = Manifest {
        path: root.join("pdx.toml"),
        source,
    };
    let doc = toml_edit::Document::parse(manifest.source.as_str())
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    manifest
        .layout(&doc)
        .map_err(|errors| io::Error::new(io::ErrorKind::InvalidData, errors[0].message.clone()))
}

/// Resolve the project pin without loading rules, dependencies or game files.
/// Supply editor text to override the manifest on disk.
pub fn rule_pin(root: &Path, text: Option<&str>) -> Result<Option<RulePin>, Vec<ConfigDiagnostic>> {
    let manifest = Manifest::read(root, text)?;
    Ok(manifest.resolve_rules()?.1)
}

/// Select rules before analysis. A failed pin never falls back to the bundle.
pub fn select_rules(root: &Path) -> Result<Selection, Vec<ConfigDiagnostic>> {
    select_with_text(root, None)
}

pub(crate) fn select_with_text(
    root: &Path,
    text: Option<&str>,
) -> Result<Selection, Vec<ConfigDiagnostic>> {
    let manifest = Manifest::read(root, text)?;
    let (doc, pin) = manifest.resolve_rules()?;
    let (base_rules, revision, version) = match pin {
        Some(pin) => (
            Arc::new(pin.load(&pin.directory)?),
            pin.revision,
            highest_stable(&pin.directory.join(RulePin::SCRIPT_DOCS)),
        ),
        None => (
            pdx_rules::bundled(),
            pdx_rules::REVISION.into(),
            version_number(pdx_rules::STELLARIS_VERSION),
        ),
    };
    let mut rules = base_rules.clone();
    let warnings = manifest.apply_overrides(&doc, &mut rules)?;
    let dependencies = crate::dependencies::parse(&doc, &manifest.source, &manifest.path)?;
    Ok(Selection {
        layout: manifest.layout(&doc)?,
        dependencies,
        rules,
        base_rules,
        warnings,
        revision,
        version,
    })
}

type Version = (u32, u32, u32);

impl RulePin {
    /// Directory containing the CWT rule files.
    pub const CONFIG: &str = "config";
    /// Directory containing the versioned game documentation.
    pub const SCRIPT_DOCS: &str = "script-docs";

    /// Strictly load a staged or installed revision. Read errors point to the
    /// manifest pin. Validation errors identify the rule file and line.
    pub fn load(&self, dir: &Path) -> Result<Rules, Vec<ConfigDiagnostic>> {
        let files = pdx_rules::read_dir(&dir.join(Self::CONFIG), true).map_err(|e| {
            let mut message = format!("Cannot load rule revision {}: {e}.", self.revision);
            let missing = dir == self.directory && matches!(dir.try_exists(), Ok(false));
            if missing {
                message.push_str(" Run pdx install rules.");
            }
            vec![ConfigDiagnostic {
                message,
                missing_rule_revision: missing.then(|| self.revision.clone()),
                ..self.location.clone()
            }]
        })?;
        let sources = files
            .iter()
            .map(|(path, text)| (path.as_str(), text.as_str()))
            .collect::<Vec<_>>();
        Rules::load(&sources).map_err(|errors| {
            errors
                .into_iter()
                .map(|(path, d)| ConfigDiagnostic {
                    code: "invalid-rules",
                    warning: false,
                    missing_rule_revision: None,
                    path: path.into(),
                    range: d.span.start..d.span.end,
                    line: d.span.line,
                    message: format!(
                        "{}: {}. Update the compiler or pin an earlier revision.",
                        d.kind, d.message
                    ),
                })
                .collect::<Vec<_>>()
        })
    }
}

pub(crate) fn version_number(text: &str) -> Option<Version> {
    fn number(part: &str) -> Option<u32> {
        if !part.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        part.parse().ok()
    }

    let mut parts = text.split('.');
    let major = number(parts.next()?)?;
    let minor = number(parts.next()?)?;
    let patch = number(parts.next().unwrap_or("0"))?;
    parts.next().is_none().then_some((major, minor, patch))
}

fn highest_stable(dir: &Path) -> Option<Version> {
    fs::read_dir(dir)
        .ok()?
        .filter_map(|entry| {
            let entry = entry.ok()?;
            if !entry.file_type().ok()?.is_dir() {
                return None;
            }
            let name = entry.file_name().into_string().ok()?;
            version_number(name.strip_prefix('v').unwrap_or(&name))
        })
        .max()
}

impl Selection {
    /// Report a game mismatch once, even if the rules target the same release.
    pub fn version_warning(
        &self,
        root: &Path,
        game: Option<&crate::Installation>,
    ) -> Option<(&'static str, String)> {
        self.warning_with_text(root, game, None)
    }

    pub(crate) fn warning_with_text(
        &self,
        root: &Path,
        game: Option<&crate::Installation>,
        text: Option<&str>,
    ) -> Option<(&'static str, String)> {
        if let Some(text) = text {
            return compatibility(self.version, game, text);
        }
        let descriptor = match optional_file(&root.join("descriptor.mod")) {
            Ok(text) => text,
            Err(e) => {
                return Some((
                    "rules-version",
                    format!("Cannot check supported_version in descriptor.mod: {e}"),
                ));
            }
        };
        compatibility(self.version, game, &descriptor)
    }
}

fn compatibility(
    version: Option<Version>,
    game: Option<&crate::Installation>,
    descriptor: &str,
) -> Option<(&'static str, String)> {
    let unknown_rules = || {
        (
            "rules-version",
            "The Stellaris version of the selected rules is unknown.".into(),
        )
    };
    let tree = parse_syntax(descriptor.trim_start_matches('\u{feff}'), Mode::Plain);
    let Some(entry) = tree.root().entries().find(|e| {
        e.key()
            .is_some_and(|k| k.syntax().text().to_string().trim_matches('"') == "supported_version")
    }) else {
        return version.is_none().then(unknown_rules);
    };
    let value = entry
        .value()
        .map(|v| v.syntax().to_string())
        .unwrap_or_default();
    let target = value.trim_matches('"');
    let number = target.strip_prefix('v').unwrap_or(target);
    let Some((major, minor, _)) = version_number(number.strip_suffix(".*").unwrap_or(number))
    else {
        return Some((
            "rules-version",
            format!("Unknown supported_version '{target}' in descriptor.mod."),
        ));
    };
    if let Some(game) = game
        && let Some((a, b, _)) = version_number(&game.version)
        && (major, minor) != (a, b)
    {
        return Some((
            "game-version",
            format!(
                "Installed Stellaris {} differs from supported_version '{target}' in descriptor.mod.",
                game.version
            ),
        ));
    }
    let Some((a, b, patch)) = version else {
        return Some(unknown_rules());
    };
    if (major, minor) == (a, b) {
        return None;
    }
    Some((
        "rules-version",
        format!(
            "Rules for Stellaris {a}.{b}.{patch} differ from supported_version '{target}' in descriptor.mod."
        ),
    ))
}

#[test]
fn compares_installed_version_and_accepts_patch_differences() {
    let game = crate::Installation {
        root: PathBuf::new(),
        label: "Test v4.6.2 (0abc)".into(),
        version: "4.6.2".into(),
        checksum: "0abc".into(),
    };
    for (target, warn) in [
        ("4.6.0", false),
        ("v4.6.*", false),
        ("4.5.*", true),
        ("5.6.2", true),
    ] {
        let descriptor = format!("supported_version = \"{target}\"");
        let warning = compatibility(Some((4, 6, 2)), Some(&game), &descriptor);
        assert_eq!(warning.is_some(), warn, "{target}");
        if let Some((code, message)) = warning {
            assert_eq!(code, "game-version");
            assert!(message.contains("4.6.2"));
        }
    }
}

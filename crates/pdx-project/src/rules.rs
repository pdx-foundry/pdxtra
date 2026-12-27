use pdx_rules::Rules;
use pdxscript::script::{Mode, parse_syntax};
use std::{
    env, fs, io,
    ops::Range,
    path::{Path, PathBuf},
    sync::Arc,
};

pub struct Selection {
    pub(crate) dependencies: Vec<crate::dependencies::Dependency>,
    pub rules: Arc<Rules>,
    pub(crate) revision: String,
    version: Option<Version>,
}

/// A pdx.toml or CWT diagnostic with a half-open UTF-8 byte range and one-based line.
#[derive(Clone)]
pub struct ConfigDiagnostic {
    pub code: &'static str,
    pub warning: bool,
    pub path: PathBuf,
    pub range: Range<usize>,
    pub line: usize,
    pub message: String,
}

struct Pin {
    revision: String,
    range: Range<usize>,
}

fn pin(doc: &toml_edit::Document<&str>) -> Result<Option<Pin>, (Range<usize>, String)> {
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
        if key != "revision" {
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
    Ok(Some(Pin {
        revision: hash.to_ascii_lowercase(),
        range,
    }))
}

fn store() -> Option<PathBuf> {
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

/// Select rules before analysis. A failed pin never falls back to the bundle.
pub fn select_rules(root: &Path) -> Result<Selection, Vec<ConfigDiagnostic>> {
    let path = root.join("pdx.toml");
    let source = optional_file(&path).map_err(|e| {
        vec![ConfigDiagnostic {
            code: "invalid-rules",
            warning: false,
            path: path.clone(),
            range: 0..0,
            line: 1,
            message: e.to_string(),
        }]
    })?;
    let error = |range: Range<usize>, message| {
        vec![ConfigDiagnostic {
            code: "invalid-rules",
            warning: false,
            path: path.clone(),
            line: 1 + source.as_bytes()[..range.start]
                .iter()
                .filter(|&&b| b == b'\n')
                .count(),
            range,
            message,
        }]
    };
    let doc = toml_edit::Document::parse(source.as_str())
        .map_err(|e| error(e.span().unwrap_or_default(), e.message().to_owned()))?;
    let pin = pin(&doc).map_err(|(range, message)| error(range, message))?;
    let mut selection = match pin {
        Some(pin) => load_pin(pin, error),
        None => Ok(Selection {
            dependencies: vec![],
            rules: pdx_rules::bundled(),
            revision: pdx_rules::REVISION.into(),
            version: version_number(pdx_rules::STELLARIS_VERSION),
        }),
    }?;
    selection.dependencies = crate::dependencies::parse(&doc, &source, &path)?;
    Ok(selection)
}

type Version = (u32, u32, u32);

fn load_pin(
    Pin { revision, range }: Pin,
    error: impl Fn(Range<usize>, String) -> Vec<ConfigDiagnostic>,
) -> Result<Selection, Vec<ConfigDiagnostic>> {
    let store = store().ok_or_else(|| {
        error(
            range.clone(),
            "Cannot locate the rule store. Set PDX_RULES_DIR.".into(),
        )
    })?;
    let dir = std::path::absolute(store.join(&revision))
        .map_err(|e| error(range.clone(), e.to_string()))?;
    let files = pdx_rules::read_dir(&dir.join("config"), true).map_err(|e| {
        error(
            range,
            format!("Cannot load rule revision {revision}: {e}. Run pdx install rules."),
        )
    })?;
    let sources = files
        .iter()
        .map(|(path, text)| (path.as_str(), text.as_str()))
        .collect::<Vec<_>>();
    let rules = Rules::load(&sources).map_err(|errors| {
        errors
            .into_iter()
            .map(|(path, d)| ConfigDiagnostic {
                code: "invalid-rules",
                warning: false,
                path: path.into(),
                range: d.span.start..d.span.end,
                line: d.span.line,
                message: format!(
                    "{}: {}. Update the compiler or pin an earlier revision.",
                    d.kind, d.message
                ),
            })
            .collect::<Vec<_>>()
    })?;
    Ok(Selection {
        dependencies: vec![],
        rules: Arc::new(rules),
        revision,
        version: highest_stable(&dir.join("script-docs")),
    })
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

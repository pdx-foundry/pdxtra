//! One level of installed, playable mods. Never load their project configuration.
use crate::{ConfigDiagnostic, Installation, Selection, Vanilla, project_paths};
use pdx_analysis::{Database, Facts, Project, inline_scripts};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::Arc,
};

pub struct Providers {
    pub(crate) vanilla: Vanilla,
    pub(crate) dependencies: Vec<(String, Arc<Facts>)>,
    pub(crate) missing: bool,
    pub(crate) conflicting_scripts: std::collections::BTreeSet<String>,
}

enum Source {
    Path(PathBuf),
    Workshop(String),
}

pub(crate) struct Dependency {
    name: String,
    source: Source,
    entry: ConfigDiagnostic,
}

fn source(item: &toml_edit::Item) -> Result<Source, &'static str> {
    let expected = "Expected exactly one source, 'path' or 'workshop'.";
    let table = item.as_table_like().ok_or(expected)?;
    if table.contains_key("library") {
        return Err("The 'library' source is deferred and is not supported.");
    }
    if table.len() != 1 {
        return Err(expected);
    }
    if let Some(path) = table.get("path") {
        return path
            .as_str()
            .filter(|s| !s.trim().is_empty())
            .map(|s| Source::Path(s.into()))
            .ok_or("Expected a nonempty mod directory path.");
    }
    table
        .get("workshop")
        .ok_or(expected)?
        .as_str()
        .filter(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
        .map(|s| Source::Workshop(s.into()))
        .ok_or("Expected a quoted numeric Workshop ID.")
}

pub(crate) fn parse(
    doc: &toml_edit::Document<&str>,
    text: &str,
    path: &Path,
) -> Result<Vec<Dependency>, Vec<ConfigDiagnostic>> {
    let Some(item) = doc.get("dependencies") else {
        return Ok(vec![]);
    };
    let diagnostic = |range: std::ops::Range<usize>, message: String| ConfigDiagnostic {
        code: crate::CommandCode::InvalidDependency,
        missing_rule_revision: None,
        path: path.into(),
        line: 1 + text[..range.start].bytes().filter(|&b| b == b'\n').count(),
        range,
        message,
    };
    let Some(table) = item.as_table_like() else {
        return Err(vec![diagnostic(
            item.span().unwrap_or_default(),
            "Expected a [dependencies] table.".into(),
        )]);
    };
    let mut specs = Vec::new();
    let mut errors = Vec::new();
    for (name, value) in table.iter() {
        let range = table
            .key(name)
            .and_then(|key| key.span())
            .or_else(|| value.span())
            .unwrap_or_default();
        let mut entry = diagnostic(range, String::new());
        match source(value) {
            Ok(source) if !name.trim().is_empty() => specs.push(Dependency {
                name: name.into(),
                source,
                entry,
            }),
            result => {
                let reason = result.err().unwrap_or("Expected a nonempty name.");
                entry.message = format!("Dependency '{name}': {reason}");
                errors.push(entry);
            }
        }
    }
    if !errors.is_empty() {
        return Err(errors);
    }
    specs.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(specs)
}

pub(crate) fn steam_libraries(game: &Path) -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if let Some(dir) = game.ancestors().find(|dir| dir.ends_with("steamapps")) {
        roots.push(dir.to_owned());
    }
    if let Ok(steam) = crate::installation::default_steam() {
        roots.push(steam.join("steamapps"));
    }
    let mut libraries = roots.clone();
    for root in roots {
        let Ok(vdf) = fs::read_to_string(root.join("libraryfolders.vdf")) else {
            continue;
        };
        for line in vdf.lines() {
            if let Some(path) = line
                .trim()
                .strip_prefix("\"path\"")
                .and_then(|s| s.trim().strip_prefix('"'))
                .and_then(|s| s.strip_suffix('"'))
            {
                libraries.push(PathBuf::from(path.replace("\\\\", "\\")).join("steamapps"));
            }
        }
    }
    libraries.sort();
    libraries.dedup();
    libraries
}

impl Dependency {
    pub(crate) fn candidates(
        &self,
        root: &Path,
        libraries: &std::cell::LazyCell<Vec<PathBuf>, impl FnOnce() -> Vec<PathBuf>>,
    ) -> Vec<PathBuf> {
        match &self.source {
            Source::Path(path) => vec![root.join(path)],
            Source::Workshop(id) => libraries
                .iter()
                .map(|dir| dir.join("workshop/content/281990").join(id))
                .collect(),
        }
    }
}

impl Selection {
    /// Local dependencies only. Workshop content stays fixed between saves.
    pub fn path_dependencies(&self, root: &Path) -> impl Iterator<Item = PathBuf> {
        self.dependencies
            .iter()
            .filter_map(|dep| match &dep.source {
                Source::Path(path) => Some(root.join(path)),
                Source::Workshop(_) => None,
            })
    }

    pub fn has_dependencies(&self) -> bool {
        !self.dependencies.is_empty()
    }

    /// Collect only exported facts and inline bodies. Each mod sees vanilla alone.
    pub fn providers(
        &self,
        root: &Path,
        game: &Installation,
        vanilla: Vanilla,
        mut report: impl FnMut(ConfigDiagnostic),
    ) -> Providers {
        let mut dependencies = Vec::new();
        let mut scripts = pdx_analysis::InlineScripts::new();
        let mut missing = false;
        let mut conflicting_scripts = std::collections::BTreeSet::new();
        let libraries = std::cell::LazyCell::new(|| steam_libraries(&game.root));
        for dep in &self.dependencies {
            let name = &dep.name;
            if let Source::Path(path) = &dep.source
                && path.is_absolute()
            {
                report(ConfigDiagnostic {
                    code: crate::CommandCode::AbsoluteDependencyPath,
                    message: format!(
                        "Dependency '{name}' uses a machine-specific absolute path: {}",
                        path.display()
                    ),
                    ..dep.entry.clone()
                });
            }
            let candidates = dep.candidates(root, &libraries);
            let Some(dir) = candidates.iter().find(|dir| dir.is_dir()) else {
                missing = true;
                let searched = candidates
                    .iter()
                    .map(|p| p.display().to_string())
                    .collect::<Vec<_>>()
                    .join(", ");
                report(ConfigDiagnostic {
                    code: crate::CommandCode::MissingDependency,
                    message: format!("Dependency '{name}' is missing. Searched {searched}."),
                    ..dep.entry.clone()
                });
                continue;
            };
            let db = Database::default();
            let rules = &self.base_rules;
            let (files, inventory) = match project_paths(dir, rules, None).and_then(|paths| {
                let files = crate::installation::external_files(&db, dir, paths.scripts)?;
                Ok((files, paths.inventory))
            }) {
                Ok(files) => files,
                Err(error) => {
                    missing = true;
                    report(ConfigDiagnostic {
                        code: crate::CommandCode::UnreadableDependency,
                        message: format!(
                            "Cannot read dependency '{name}' at {}: {error}",
                            dir.display()
                        ),
                        ..dep.entry.clone()
                    });
                    continue;
                }
            };
            let project = Project::builder("src/mod.pdx".into(), files, rules.clone())
                .inventory(inventory)
                .vanilla(Some(vanilla.facts.clone()))
                .external_scripts(vanilla.scripts.clone())
                .new(&db);
            dependencies.push((
                name.clone(),
                Arc::new(crate::installation::provider_facts(&db, project, dir)),
            ));
            for (path, body) in inline_scripts(&db, project) {
                if scripts.get(&path).is_some_and(|prior| prior != &body) {
                    conflicting_scripts.insert(path);
                } else {
                    scripts.insert(path, body);
                }
            }
        }
        let mut vanilla = vanilla;
        vanilla.scripts.extend(scripts);
        Providers {
            vanilla,
            dependencies,
            missing,
            conflicting_scripts,
        }
    }
}

impl Providers {
    pub fn missing(&self) -> bool {
        self.missing
    }
}

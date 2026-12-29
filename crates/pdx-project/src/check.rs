use crate::{ConfigDiagnostic, Installation, Vanilla, load_sources};
use pdx_analysis::{Database, Project};
use std::{
    io,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

pub enum CheckMode {
    /// Require Stellaris unless dependency diagnostics can still be produced.
    Strict,
    /// Skip installation discovery altogether.
    Reduced,
    /// Continue with local checks if Stellaris is absent.
    Editor,
}

pub enum LoadEvent<'a> {
    Rules {
        revision: &'a str,
        pinned: bool,
        overrides: bool,
    },
    Config(ConfigDiagnostic),
    Output(&'a Path, Option<&'a Path>),
    Warning(&'static str, String),
    Reduced(String),
    Game(&'a Installation, Duration),
}

pub enum LoadError {
    /// Details have already been reported as configuration diagnostics.
    Configuration,
    Installation(io::Error),
    Analysis(String),
}

/// Prepare analysis at a discovered project root, reporting setup diagnostics in order.
/// Rule selection failures emit configuration diagnostics and return
/// `LoadError::Configuration`. Dependency diagnostics can accompany a loaded
/// project so callers can still report errors in local files.
pub fn load_check(
    db: &Database,
    root: &Path,
    output: Option<&Path>,
    mode: CheckMode,
    no_cache: bool,
    report: impl FnMut(LoadEvent<'_>),
) -> Result<Project, LoadError> {
    CheckLoader::default().load(db, root, output, mode, no_cache, report)
}

/// Retain game facts across editor configuration changes for the same rule revision.
#[derive(Default)]
pub struct CheckLoader {
    vanilla: Option<(String, Vanilla)>,
    pub manifest: Option<std::sync::Arc<str>>,
    pub descriptor: Option<std::sync::Arc<str>>,
}

/// Resolved configuration for a check. Both passes use the same rules and installation.
pub struct PreparedCheck {
    selection: crate::Selection,
    outputs: crate::destination::Outputs,
    installation: Option<Installation>,
    mode: CheckMode,
}

/// List project-relative inputs, including drafts and assets. The caller tracks
/// pdx.toml and descriptor.mod separately, even when configuration is invalid.
/// Read destination records on every scan, including builds by other processes.
/// Discovery must work before validation succeeds so a save can fix a failed load.
/// Call `visit` with each absolute directory before reading its entries.
pub fn watch_files(
    root: &Path,
    output: Option<&Path>,
    deployment: Option<&Path>,
    mut visit: impl FnMut(&Path) -> io::Result<()>,
) -> io::Result<Vec<PathBuf>> {
    let layout = crate::rules::layout(root).unwrap_or_default();
    let mut outputs = crate::destination::discover(root, &layout, output)?.directories;
    // The first deployment has no record yet.
    if let Some(path) = deployment.and_then(|p| p.strip_prefix(root).ok()) {
        outputs.push(pdx_analysis::output_path_key(path));
        outputs.push(pdx_analysis::output_path_key(
            &path.with_added_extension("mod"),
        ));
    }
    // Rules only affect which inventory files also appear in scripts.
    let inputs = crate::Inputs {
        rules: &pdx_rules::bundled(),
        full: false,
        source: Some(layout.source()),
        exclude: &layout.exclude,
        outputs: &outputs,
    };
    let mut paths = crate::ProjectPaths::default();
    crate::collect_files(root, Path::new(""), inputs, None, &mut paths, &mut visit)?;
    let mut files = paths.scripts;
    files.extend(paths.inventory.file_paths().map(Path::to_owned));
    Ok(files)
}

impl PreparedCheck {
    pub fn selection(&self) -> &crate::Selection {
        &self.selection
    }

    pub fn installation(&self) -> Option<&Installation> {
        self.installation.as_ref()
    }

    /// Check deployment paths for overlap and report the previous location.
    pub fn deployment(&self, root: &Path, path: &Path) -> io::Result<Option<PathBuf>> {
        crate::destination::deployment(root, &self.selection, &self.outputs, path)
    }

    /// Whether the local snapshot can be supplemented with provider facts.
    pub fn has_installation(&self) -> bool {
        self.installation.is_some()
    }

    /// Build the editor's local snapshot without waiting for providers.
    pub fn local(&self, db: &Database, root: &Path) -> Result<Project, LoadError> {
        load_sources(
            db,
            root,
            self.selection.rules.clone(),
            self.outputs.directories.clone(),
            None,
            &self.selection.layout,
        )
        .map_err(|error| LoadError::Analysis(format!("{}: {error}", root.display())))
    }
}

impl CheckLoader {
    pub fn load(
        &mut self,
        db: &Database,
        root: &Path,
        output: Option<&Path>,
        mode: CheckMode,
        no_cache: bool,
        mut report: impl FnMut(LoadEvent<'_>),
    ) -> Result<Project, LoadError> {
        let prepared = self.prepare(root, output, mode, &mut report)?;
        self.load_prepared(db, root, prepared, no_cache, report)
    }

    /// Resolve rules and installation without analyzing the game or dependencies.
    pub fn prepare(
        &self,
        root: &Path,
        output: Option<&Path>,
        mode: CheckMode,
        mut report: impl FnMut(LoadEvent<'_>),
    ) -> Result<PreparedCheck, LoadError> {
        let selection =
            crate::rules::select_with_text(root, self.manifest.as_deref()).map_err(|errors| {
                for error in errors {
                    report(LoadEvent::Config(error));
                }
                LoadError::Configuration
            })?;
        report(LoadEvent::Rules {
            revision: &selection.revision,
            pinned: selection.pinned,
            overrides: !std::sync::Arc::ptr_eq(&selection.rules, &selection.base_rules),
        });
        let outputs = crate::destination::checked(root, &selection, output, |outputs| {
            report(LoadEvent::Output(
                &outputs.destination,
                outputs.previous.as_deref(),
            ));
        })
        .map_err(|error| {
            report(LoadEvent::Config(*error));
            LoadError::Configuration
        })?;
        let installation = if matches!(mode, CheckMode::Reduced) {
            report(LoadEvent::Reduced("Reduced checks. Skipped reference checks, calls into vanilla and expansion of vanilla inline scripts.".into()));
            None
        } else {
            let allow_missing = matches!(mode, CheckMode::Editor) || selection.has_dependencies();
            match Installation::find() {
                Ok(game) => Some(game),
                Err(error) if error.kind() == io::ErrorKind::NotFound && allow_missing => {
                    report(LoadEvent::Reduced(format!(
                        "{error} Skipped dependency analysis and reference checks."
                    )));
                    None
                }
                Err(error) => return Err(LoadError::Installation(error)),
            }
        };
        for warning in &selection.warnings {
            report(LoadEvent::Config(warning.clone()));
        }
        if let Some((code, message)) =
            selection.warning_with_text(root, installation.as_ref(), self.descriptor.as_deref())
        {
            report(LoadEvent::Warning(code, message));
        }
        Ok(PreparedCheck {
            selection,
            outputs,
            installation,
            mode,
        })
    }

    /// Complete a prepared check with game and dependency facts when available.
    pub fn load_prepared(
        &mut self,
        db: &Database,
        root: &Path,
        prepared: PreparedCheck,
        no_cache: bool,
        mut report: impl FnMut(LoadEvent<'_>),
    ) -> Result<Project, LoadError> {
        let PreparedCheck {
            selection,
            outputs,
            installation,
            mode,
        } = prepared;
        let providers = if let Some(game) = installation {
            let start = Instant::now();
            let vanilla = if no_cache {
                game.analyze(selection.base_rules.clone())
            } else {
                match &self.vanilla {
                    Some((revision, data)) if revision == &selection.revision => Ok(data.clone()),
                    _ => game
                        .load_vanilla(&selection, env!("CARGO_PKG_VERSION"))
                        .inspect(|data| {
                            if matches!(mode, CheckMode::Editor) {
                                self.vanilla = Some((selection.revision.clone(), data.clone()));
                            }
                        }),
                }
            }
            .map_err(|error| LoadError::Analysis(format!("Cannot analyze Stellaris: {error}")))?;
            report(LoadEvent::Game(&game, start.elapsed()));
            Some(selection.providers(root, &game, vanilla, |d| report(LoadEvent::Config(d))))
        } else {
            None
        };
        load_sources(
            db,
            root,
            selection.rules,
            outputs.directories,
            providers,
            &selection.layout,
        )
        .map_err(|error| LoadError::Analysis(format!("{}: {error}", root.display())))
    }
}

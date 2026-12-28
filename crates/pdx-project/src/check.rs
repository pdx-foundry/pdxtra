use crate::{ConfigDiagnostic, Installation, load_root_with_output, select_rules};
use pdx_analysis::{Database, Project};
use std::{
    io,
    path::Path,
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
    Config(ConfigDiagnostic),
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
    mut report: impl FnMut(LoadEvent<'_>),
) -> Result<Project, LoadError> {
    let selection = select_rules(root).map_err(|errors| {
        for error in errors {
            report(LoadEvent::Config(error));
        }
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
    if let Some((code, message)) = selection.version_warning(root, installation.as_ref()) {
        report(LoadEvent::Warning(code, message));
    }
    let providers = if let Some(game) = installation {
        let start = Instant::now();
        let vanilla = if no_cache {
            game.analyze(selection.rules.clone())
        } else {
            game.load_vanilla(&selection, env!("CARGO_PKG_VERSION"))
        }
        .map_err(|error| LoadError::Analysis(format!("Cannot analyze Stellaris: {error}")))?;
        report(LoadEvent::Game(&game, start.elapsed()));
        Some(selection.providers(root, &game, vanilla, |d| report(LoadEvent::Config(d))))
    } else {
        None
    };
    load_root_with_output(db, root, selection.rules, output, providers)
        .map_err(|error| LoadError::Analysis(format!("{}: {error}", root.display())))
}

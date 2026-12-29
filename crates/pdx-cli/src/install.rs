use crate::report::Report;
use pdx_install::{Install, Installer};
use std::path::Path;

/// Install the project's missing rule pin without analyzing game or mod files.
pub fn rules(root: &Path, report: &mut Report) -> u8 {
    let pin = match pdx_project::rule_pin(root, None) {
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
    match Installer::default().install(&pin) {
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
                pdx_project::CommandCode::InstallFailed,
                format!("Cannot install rule revision {revision}: {error}"),
            );
            return 4;
        }
    }
    0
}

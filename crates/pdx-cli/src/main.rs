mod install;
mod output;
mod report;

use clap::{Parser, Subcommand};
use pdx_analysis::{Database, checked_mod, diagnostics};
use report::Report;
use std::{
    env, io,
    path::{Path, PathBuf},
    process::ExitCode,
};

#[derive(Parser)]
#[command(version)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Download missing pinned project data.
    Install {
        #[command(flatten)]
        common: ProjectOptions,
        /// Install only the pinned rules.
        #[arg(value_parser = ["rules"])]
        target: Option<String>,
    },
    /// Analyze the project without writing mod files.
    Check(Options),
    /// Write generated files to an absent or empty directory.
    Build {
        #[command(flatten)]
        options: Options,
        /// Destination (defaults to out/ under the project root).
        #[arg(long)]
        out: Option<PathBuf>,
    },
}

#[derive(clap::Args)]
struct ProjectOptions {
    /// Exact project directory. Otherwise search upwards from the current directory.
    #[arg(long)]
    project: Option<PathBuf>,
    /// Print a single JSON report to stdout.
    #[arg(long)]
    json: bool,
}

#[derive(clap::Args)]
struct Options {
    #[command(flatten)]
    common: ProjectOptions,
    /// Skip reference checks and calls into vanilla without reading Stellaris.
    #[arg(long)]
    reduced: bool,
    /// Read Stellaris directly without reading or writing the vanilla cache.
    #[arg(long)]
    no_cache: bool,
}

fn main() -> ExitCode {
    let cli = match Cli::try_parse() {
        Ok(cli) => cli,
        Err(error) if error.use_stderr() && env::args_os().any(|arg| arg == "--json") => {
            let mut report = Report::new(true);
            report.error("invalid-arguments", error.to_string());
            return report.finish(2);
        }
        Err(error) => error.exit(),
    };
    let common = match &cli.command {
        Command::Install { common, .. } => common,
        Command::Check(options) | Command::Build { options, .. } => &options.common,
    };
    let mut report = Report::new(common.json);
    let status = run(&cli.command, common.project.as_deref(), &mut report);
    report.finish(status)
}

fn project_root(project: Option<&Path>) -> io::Result<PathBuf> {
    let start = project.unwrap_or(Path::new("."));
    let root = pdx_project::discover(start)?;
    if project.is_some() && start.canonicalize()? != root {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            "expected pdx.toml or descriptor.mod in the specified directory",
        ));
    }
    Ok(root)
}

fn run(command: &Command, project: Option<&Path>, report: &mut Report) -> u8 {
    let root = match project_root(project) {
        Ok(root) => root,
        Err(error) => {
            report.error(
                "invalid-project",
                format!("{}: {error}", project.unwrap_or(Path::new(".")).display()),
            );
            return 2;
        }
    };
    let (options, destination) = match command {
        Command::Install { .. } => return install::rules(&root, report),
        Command::Check(options) => (options, None),
        Command::Build { options, out } => (options, out.as_deref()),
    };
    let selection = match pdx_project::select_rules(&root) {
        Ok(selection) => selection,
        Err(errors) => {
            for error in errors {
                report.config_diagnostic(&root, error);
            }
            return 2;
        }
    };
    let providers = match prepare_check(&root, &selection, options, report) {
        Ok(providers) => providers,
        Err(status) => return status,
    };
    let missing = providers
        .as_ref()
        .is_some_and(pdx_project::Providers::missing);
    let db = Database::default();
    let project = match pdx_project::load_root_with_output(
        &db,
        &root,
        selection.rules,
        destination,
        providers,
    ) {
        Ok(project) => project,
        Err(error) => {
            report.error("analysis-failed", format!("{}: {error}", root.display()));
            return 3;
        }
    };
    let diagnostics = diagnostics(&db, project);
    for diagnostic in diagnostics {
        report.diagnostic(&root, diagnostic);
    }
    if missing {
        return 2;
    }
    let Some(checked) = checked_mod(&db, project) else {
        return 1;
    };
    if let Command::Build { out, .. } = command {
        let destination = out.clone().unwrap_or_else(|| root.join("out"));
        if let Err(error) = output::write(&destination, pdx_emit::render(checked)) {
            report.error(
                "output-failed",
                format!("{}: {error}", destination.display()),
            );
            return 4;
        }
    }
    0
}

fn prepare_check(
    root: &Path,
    selection: &pdx_project::Selection,
    options: &Options,
    report: &mut Report,
) -> Result<Option<pdx_project::Providers>, u8> {
    let installation = if options.reduced {
        report.reduced();
        None
    } else {
        match pdx_project::Installation::find() {
            Ok(game) => Some(game),
            Err(error)
                if selection.has_dependencies() && error.kind() == io::ErrorKind::NotFound =>
            {
                report.missing_game(error);
                None
            }
            Err(error) => {
                report.error("invalid-installation", error.to_string());
                return Err(2);
            }
        }
    };
    if let Some((code, message)) = selection.version_warning(root, installation.as_ref()) {
        report.warning(code, message);
    }
    let Some(game) = installation else {
        return Ok(None);
    };
    let start = std::time::Instant::now();
    let vanilla = if options.no_cache {
        game.analyze(selection.rules.clone())
    } else {
        game.load_vanilla(selection, env!("CARGO_PKG_VERSION"))
    }
    .map_err(|error| {
        report.error(
            "analysis-failed",
            format!("Cannot analyze Stellaris: {error}"),
        );
        3
    })?;
    report.game(&game, start.elapsed());
    Ok(Some(selection.providers(root, &game, vanilla, |d| {
        report.config_diagnostic(root, d)
    })))
}

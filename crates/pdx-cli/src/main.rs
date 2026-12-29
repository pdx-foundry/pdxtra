mod confirmation;
mod install;
mod output;
mod report;

use clap::{Parser, Subcommand};
use pdx_analysis::{Database, checked_mod, diagnostic_report};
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
    /// Write generated and plain mod files and safely update previous output.
    Build {
        #[command(flatten)]
        options: Options,
        /// Override project.out_dir (default out/). Relative to the current directory.
        #[arg(long)]
        out: Option<PathBuf>,
        /// Ask before discarding edits to owned output files. Requires a terminal.
        #[arg(long)]
        discard_edits: bool,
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
    let (options, destination, discard_edits) = match command {
        Command::Install { .. } => return install::rules(&root, report),
        Command::Check(options) => (options, None, false),
        Command::Build {
            options,
            out,
            discard_edits,
        } => (options, out.as_deref(), *discard_edits),
    };
    if discard_edits && !confirmation::interactive() {
        report.error(
            "invalid-arguments",
            "--discard-edits requires a terminal on stdin and stderr".into(),
        );
        return 2;
    }
    use pdx_project::{CheckMode, LoadEvent};
    let mode = if options.reduced {
        CheckMode::Reduced
    } else {
        CheckMode::Strict
    };
    let db = Database::default();
    let mut previous = None;
    let mut output = None;
    let loaded = pdx_project::load_check(
        &db,
        &root,
        destination,
        mode,
        options.no_cache,
        |event| match event {
            LoadEvent::Output(path, old) => {
                if matches!(command, Command::Build { .. }) {
                    report.operation = Some(output::Operation::new(path.to_owned()));
                    previous = old.map(Path::to_owned);
                    output = Some(output::Destination::open(&root, path));
                }
            }
            LoadEvent::Config(d) => report.config_diagnostic(&root, d),
            LoadEvent::Warning(code, message) => report.warning(code, message),
            LoadEvent::Reduced(message) => report.reduced(message),
            LoadEvent::Game(game, elapsed) => report.game(game, elapsed),
        },
    );
    let output = match output.transpose() {
        Ok(output) => output,
        Err(error) => {
            report.error("output-failed", error.to_string());
            return 4;
        }
    };
    if let Some(destination) = &output
        && destination.recovered
    {
        report.info(
            "output-recovered",
            format!(
                "Recovered interrupted write to {}",
                destination.path.display()
            ),
        );
    }
    let project = match loaded {
        Ok(project) => project,
        Err(pdx_project::LoadError::Configuration) => return 2,
        Err(pdx_project::LoadError::Installation(error)) => {
            report.error("invalid-installation", error.to_string());
            return 2;
        }
        Err(pdx_project::LoadError::Analysis(message)) => {
            report.error("analysis-failed", message);
            return 3;
        }
    };
    let analysis = diagnostic_report(&db, project);
    report.suppressed = analysis.suppressed;
    for diagnostic in &analysis.diagnostics {
        report.diagnostic(&root, diagnostic);
    }
    if *project.missing_dependency(&db) {
        return 2;
    }
    let Some(checked) = checked_mod(&db, project) else {
        return 1;
    };
    if let Some(output) = output {
        let destination = output.path.clone();
        let mut confirm = confirmation::discard_edits;
        let prompt = discard_edits.then_some(&mut confirm as &mut confirmation::Confirm);
        match output.write(&root, pdx_emit::render(checked), previous.is_some(), prompt) {
            Ok(None) => {
                report.info("build-cancelled", "Build cancelled.".into());
                return 5;
            }
            Ok(Some(operation)) => {
                for refusal in &operation.refused {
                    report.error(
                        "output-failed",
                        format!(
                            "{}: {}",
                            destination.join(&refusal.path).display(),
                            refusal.reason
                        ),
                    );
                }
                let failed = !operation.refused.is_empty();
                report.operation = Some(operation);
                if failed {
                    return 4;
                }
                if let Some(old) = previous {
                    report.info(
                        "previous-output",
                        format!("Previous build output left at {}", old.display()),
                    );
                }
            }
            Err(error) => {
                report.error(
                    "output-failed",
                    format!("{}: {error}", destination.display()),
                );
                return 4;
            }
        }
    }
    0
}

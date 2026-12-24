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
    /// Analyze the project without writing files.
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
struct Options {
    /// Exact project directory. Otherwise search upwards from the current directory.
    #[arg(long)]
    project: Option<PathBuf>,
    /// Print a single JSON report to stdout.
    #[arg(long)]
    json: bool,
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
    let options = match &cli.command {
        Command::Check(options) | Command::Build { options, .. } => options,
    };
    let mut report = Report::new(options.json);
    let status = run(&cli.command, options.project.as_deref(), &mut report);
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
    let selection = match pdx_project::select_rules(&root) {
        Ok(selection) => selection,
        Err(errors) => {
            for error in errors {
                report.rule_error(&root, error);
            }
            return 2;
        }
    };
    if let Some(message) = selection.warning {
        report.version_warning(message);
    }
    let db = Database::default();
    let destination = match command {
        Command::Build { out, .. } => out.as_deref(),
        Command::Check(_) => None,
    };
    let project = match pdx_project::load_root_with_output(&db, &root, selection.rules, destination)
    {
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

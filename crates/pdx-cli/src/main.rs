mod confirmation;
mod deploy;
mod install;
mod output;
mod report;
#[cfg(test)]
#[path = "../tests/support/snapshot.rs"]
mod snapshot;
mod watch;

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
    /// Review and remove recorded builds and deployments.
    Clean {
        #[command(flatten)]
        common: ProjectOptions,
        /// Preview the default selection without changing files.
        #[arg(long)]
        dry_run: bool,
        /// Include edited owned files in the confirmation.
        #[arg(long)]
        discard_edits: bool,
    },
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
    /// Build and install a mod for the Stellaris launcher.
    Deploy {
        #[command(flatten)]
        options: Options,
        /// Run again after saved changes until Ctrl-C.
        #[arg(long, conflicts_with = "discard_edits")]
        watch: bool,
        #[command(flatten)]
        deploy: deploy::DeployOptions,
        /// Confirm edited build and deployment files together.
        #[arg(long)]
        discard_edits: bool,
    },
    /// Write generated and plain mod files and safely update previous output.
    Build {
        #[command(flatten)]
        options: Options,
        /// Run again after saved changes until Ctrl-C.
        #[arg(long, conflicts_with = "discard_edits")]
        watch: bool,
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
    /// Print one JSON report per attempt to stdout.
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
            report.error(
                pdx_project::CommandCode::InvalidArguments,
                error.to_string(),
            );
            return report.finish(2);
        }
        Err(error) => error.exit(),
    };
    let common = match &cli.command {
        Command::Clean { common, .. } | Command::Install { common, .. } => common,
        Command::Check(options)
        | Command::Build { options, .. }
        | Command::Deploy { options, .. } => &options.common,
    };
    let mut report = Report::new(common.json);
    let root = match project_root(common.project.as_deref()) {
        Ok(root) => root,
        Err(error) => {
            let start = common.project.as_deref().unwrap_or(Path::new("."));
            report.error(
                pdx_project::CommandCode::InvalidProject,
                format!("{}: {error}", start.display()),
            );
            return report.finish(2);
        }
    };
    if matches!(
        cli.command,
        Command::Build { watch: true, .. } | Command::Deploy { watch: true, .. }
    ) {
        return watch::run(&cli.command, &root, common.json);
    }
    let status = run(&cli.command, &root, &mut report, &mut Engine::default());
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

#[derive(Default)]
struct Engine {
    db: Database,
    project: Option<pdx_analysis::Project>,
    diagnostics: Vec<pdx_project::ConfigDiagnostic>,
    watch: Option<watch::Session>,
}

impl Engine {
    fn load(
        &mut self,
        loader: &mut pdx_project::CheckLoader,
        root: &Path,
        prepared: pdx_project::PreparedCheck,
        no_cache: bool,
        mut events: impl FnMut(pdx_project::LoadEvent<'_>),
    ) -> Result<pdx_analysis::Project, pdx_project::LoadError> {
        use pdx_project::LoadEvent;
        if let Some(session) = &mut self.watch {
            session
                .prepare(root, &prepared)
                .map_err(pdx_project::LoadError::Installation)?;
            if let Some(project) = self.project {
                if let Some(game) = prepared.installation() {
                    events(LoadEvent::Game(game, std::time::Duration::ZERO));
                }
                for d in &self.diagnostics {
                    events(LoadEvent::Config(d.clone()));
                }
                return Ok(project);
            }
        }
        self.diagnostics.clear();
        let project = loader.load_prepared(&self.db, root, prepared, no_cache, |event| {
            if let LoadEvent::Config(d) = &event {
                self.diagnostics.push(d.clone());
            }
            events(event);
        })?;
        self.project = Some(project);
        Ok(project)
    }
}

fn run(command: &Command, root: &Path, report: &mut Report, engine: &mut Engine) -> u8 {
    let (options, destination, discard_edits) = match command {
        Command::Clean {
            dry_run,
            discard_edits,
            ..
        } => return output::clean(root, *dry_run, *discard_edits, report),
        Command::Install { .. } => return install::rules(root, report),
        Command::Deploy {
            options,
            discard_edits,
            ..
        } => (options, None, *discard_edits),
        Command::Check(options) => (options, None, false),
        Command::Build {
            options,
            out,
            discard_edits,
            ..
        } => (options, out.as_deref(), *discard_edits),
    };
    if discard_edits && !confirmation::interactive() {
        report.error(
            pdx_project::CommandCode::InvalidArguments,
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

    let mut previous = None;
    let mut output = None;
    let mut deployment = None;
    let mut previous_deployment = None;
    if let Command::Deploy { deploy, .. } = command {
        match deploy.destination(root) {
            Ok(path) => {
                report.deployment = Some(output::Operation::new(path.clone()));
                deployment = Some(path);
            }
            Err(e) => {
                report.error(pdx_project::CommandCode::InvalidDeployment, e.to_string());
                return 2;
            }
        }
    }
    let mut early_target = None;
    let mut loader = pdx_project::CheckLoader::default();
    let mut events = |event: LoadEvent<'_>| match event {
        LoadEvent::Rules { .. } => (),
        LoadEvent::Output(path, old) => {
            if !matches!(command, Command::Check(_)) {
                report.operation = Some(output::Operation::new(path.to_owned()));
                previous = old.map(Path::to_owned);
                output = Some(output::Destination::open(root, path));
            }
        }
        LoadEvent::Config(d) => report.config_diagnostic(root, d),
        LoadEvent::Warning(code, message) => report.warning(code, message),
        LoadEvent::Reduced(message) => report.reduced(message),
        LoadEvent::Game(game, elapsed) => report.game(game, elapsed),
    };
    let loaded = loader
        .prepare(root, destination, mode, &mut events)
        .and_then(|prepared| {
            if let Some(path) = &deployment {
                previous_deployment = prepared
                    .deployment(root, path)
                    .map_err(pdx_project::LoadError::Installation)?;
                if discard_edits || output::Destination::pending(path) {
                    early_target = Some(output::Destination::deployment(root, path));
                }
            }
            engine.load(&mut loader, root, prepared, options.no_cache, events)
        });
    let output = match output.transpose() {
        Ok(output) => output,
        Err(error) => {
            report.error(
                pdx_project::CommandCode::OutputFailed,
                format!("build: {error}"),
            );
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
    if let Some(Ok(target)) = &early_target
        && target.recovered
    {
        report.info(
            "output-recovered",
            format!(
                "Recovered interrupted deployment to {}",
                target.path.display()
            ),
        );
    }
    let project = match loaded {
        Ok(project) => project,
        Err(pdx_project::LoadError::Configuration) => return 2,
        Err(pdx_project::LoadError::Installation(error)) => {
            report.error(
                pdx_project::CommandCode::InvalidInstallation,
                error.to_string(),
            );
            return 2;
        }
        Err(pdx_project::LoadError::Analysis(message)) => {
            report.error(pdx_project::CommandCode::AnalysisFailed, message);
            return 3;
        }
    };
    let db = &engine.db;
    let analysis = diagnostic_report(db, project);
    report.suppressed = analysis.suppressed;
    for diagnostic in &analysis.diagnostics {
        report.diagnostic(root, diagnostic);
    }
    if *project.missing_dependency(db) {
        return 2;
    }
    let Some(checked) = checked_mod(db, project) else {
        return 1;
    };
    let Some(output) = output else {
        return 0;
    };
    let rendered = pdx_emit::render(checked);
    if deployment.is_some()
        && !rendered
            .copies
            .iter()
            .any(|p| p == Path::new("descriptor.mod"))
    {
        report.error(
            pdx_project::CommandCode::InvalidDeployment,
            "Deployment requires descriptor.mod in the build".into(),
        );
        return 2;
    }
    let mut approvals = output::Approvals::default();
    if discard_edits && let Some(Ok(target)) = &early_target {
        match approvals.review(root, &output, target, &rendered) {
            Ok(true) => (),
            Ok(false) => return cancelled(report),
            Err(e) => {
                report.error(
                    pdx_project::CommandCode::OutputFailed,
                    format!("Review edits: {e}"),
                );
                return 4;
            }
        }
    }
    let mut confirm = confirmation::discard_edits;
    let mut approved = |base: &Path, paths: &[PathBuf]| approvals.check(base, paths);
    let prompt: Option<&mut confirmation::Confirm> = if !discard_edits {
        None
    } else if matches!(early_target, Some(Ok(_))) {
        Some(&mut approved)
    } else {
        Some(&mut confirm)
    };
    let build = output.write(root, rendered, previous.is_some(), prompt);
    if let Err(status) = written(report, &output, build, previous, "build") {
        return status;
    }
    let Some(target) = early_target
        .or_else(|| deployment.map(|path| output::Destination::deployment(root, &path)))
    else {
        return 0;
    };
    let target = match target {
        Ok(target) => target,
        Err(e) => {
            report.error(
                pdx_project::CommandCode::OutputFailed,
                format!("deployment: {e}"),
            );
            return 4;
        }
    };
    let result = output.previous_record().and_then(|record| {
        let build = record.ok_or_else(|| io::Error::other("missing build record"))?;
        let prompt = discard_edits.then_some(&mut approved as &mut confirmation::Confirm);
        target.install(root, &build, previous_deployment.is_some(), prompt)
    });
    written(report, &target, result, previous_deployment, "deployment")
        .err()
        .unwrap_or(0)
}

fn cancelled(report: &mut Report) -> u8 {
    report.info("build-cancelled", "Build cancelled.".into());
    5
}

fn written(
    report: &mut Report,
    target: &output::Destination,
    result: io::Result<Option<output::Operation>>,
    previous: Option<PathBuf>,
    step: &str,
) -> Result<(), u8> {
    let op = match result {
        Ok(None) => return Err(cancelled(report)),
        Ok(Some(op)) => op,
        Err(e) => {
            report.error(
                pdx_project::CommandCode::OutputFailed,
                format!("{step} {}: {e}", target.path.display()),
            );
            return Err(4);
        }
    };
    for refusal in &op.refused {
        report.error(
            pdx_project::CommandCode::OutputFailed,
            format!(
                "{step} {}: {}",
                target.base().join(&refusal.path).display(),
                refusal.reason
            ),
        );
    }
    let failed = !op.refused.is_empty();
    if step == "build" {
        report.operation = Some(op);
    } else {
        report.deployment = Some(op);
    }
    if failed {
        return Err(4);
    }
    if let Some(old) = previous {
        report.info(
            "previous-output",
            format!("Previous {step} output left at {}", old.display()),
        );
    }
    Ok(())
}

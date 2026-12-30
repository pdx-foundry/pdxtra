use crate::{
    Encoding,
    publish::{Fix, Reports, Session, source_diagnostics},
};
use crossbeam_channel::{Receiver, Sender, unbounded};
use pdx_analysis::{Database, Project};
use pdx_project::{CheckLoader, ConfigDiagnostic, LoadError, LoadEvent, PreparedCheck};
use salsa::{CancellationToken, Database as _};
use std::{
    panic::{AssertUnwindSafe, catch_unwind},
    path::PathBuf,
    sync::Arc,
    thread,
};

pub struct Model {
    pub db: Database,
    pub project: Option<Project>,
    pub config: Reports,
}

pub enum Loaded {
    Rules(serde_json::Value),
    Local(Database, Project),
    Dependencies(String),
    Warning(String),
    Reduced(String),
    Finished(Database, Option<Project>, Vec<ConfigDiagnostic>),
    Failed(String),
}

pub struct Load {
    pub manifest: Option<Arc<str>>,
    pub descriptor: Option<Arc<str>>,
    pub events: Sender<Loaded>,
}

// Keep local configuration checks independent of a previous, slow provider scan.
// Each queue coalesces replacements. Only the current receiver can publish.
pub fn loader(root: PathBuf) -> Sender<Load> {
    let (send, jobs) = unbounded::<Load>();
    let (providers, scans) = unbounded::<(Load, PreparedCheck, Vec<ConfigDiagnostic>)>();
    let project_root = root.clone();
    thread::spawn(move || {
        let mut loader = CheckLoader::default();
        while let Ok(scan) = scans.recv() {
            let (job, prepared, config) = scans.try_iter().last().unwrap_or(scan);
            job.run(config, |db, report| {
                loader
                    .load_prepared(db, &project_root, prepared, false, report)
                    .map(|project| (project, None))
            });
        }
    });
    thread::spawn(move || {
        let mut loader = CheckLoader::default();
        while let Ok(job) = jobs.recv() {
            let job = jobs.try_iter().last().unwrap_or(job);
            loader.manifest = job.manifest.clone();
            loader.descriptor = job.descriptor.clone();
            let prepared = job.run(vec![], |db, report| {
                let prepared =
                    loader.prepare(&root, None, pdx_project::CheckMode::Editor, report)?;
                let project = prepared.local(db, &root)?;
                Ok((project, prepared.has_installation().then_some(prepared)))
            });
            if let Some((prepared, config)) = prepared {
                let _ = providers.send((job, prepared, config));
            }
        }
    });
    send
}

impl Load {
    fn run(
        &self,
        mut config: Vec<ConfigDiagnostic>,
        load: impl FnOnce(
            &Database,
            &mut dyn FnMut(LoadEvent<'_>),
        ) -> Result<(Project, Option<PreparedCheck>), LoadError>,
    ) -> Option<(PreparedCheck, Vec<ConfigDiagnostic>)> {
        let db = Database::default();
        let mut reduced = None;
        let outcome = catch_unwind(AssertUnwindSafe(|| {
            load(&db, &mut |event| {
                let event = match event {
                    LoadEvent::Rules {
                        revision,
                        pinned,
                        overrides,
                    } => Loaded::Rules(
                        serde_json::json!({"revision": revision, "pinned": pinned, "overrides": overrides}),
                    ),
                    LoadEvent::Output(..) => return,
                    LoadEvent::Config(d) => return config.push(d),
                    LoadEvent::Game(game, _) => Loaded::Dependencies(game.version.clone()),
                    LoadEvent::Warning(_, message) => Loaded::Warning(message),
                    LoadEvent::Reduced(reason) => {
                        reduced = Some(reason);
                        return;
                    }
                };
                let _ = self.events.send(event);
            })
        }));
        // Include warnings from the end of preparation in reduced status too.
        if let Some(reason) = reduced {
            self.events.send(Loaded::Reduced(reason)).ok()?;
        }
        let event = match outcome {
            Ok(Ok((project, Some(prepared)))) => {
                self.events.send(Loaded::Local(db, project)).ok()?;
                return Some((prepared, config));
            }
            Ok(Ok((project, None))) => Loaded::Finished(db, Some(project), config),
            Ok(Err(LoadError::Configuration)) => Loaded::Finished(db, None, config),
            Ok(Err(LoadError::Installation(e))) => Loaded::Failed(e.to_string()),
            Ok(Err(LoadError::Analysis(e))) => Loaded::Failed(e),
            Err(_) => Loaded::Failed("Project loader panicked".into()),
        };
        let _ = self.events.send(event);
        None
    }
}

type Publication = (Reports, Vec<Fix>);
pub type Checked = Result<Publication, String>;

pub type Check = Job<Publication>;

pub struct Job<T> {
    pub cancel: CancellationToken,
    pub result: Receiver<Result<T, String>>,
}

impl Check {
    pub fn start(model: &Model, session: &Session, encoding: Encoding) -> Self {
        let workspace = session.workspace.clone();
        let plain_files = session.plain_files;
        let documents = session
            .open
            .iter()
            .map(|(path, (version, _))| {
                (path.clone(), (*version, session.hidden_boms.contains(path)))
            })
            .collect();
        let project = model.project;
        let mut reports = model.config.clone();
        Self::spawn(model.db.clone(), move |db| {
            let fixes = if let Some(project) = project {
                source_diagnostics(
                    db,
                    project,
                    &workspace,
                    plain_files,
                    &documents,
                    encoding,
                    &mut reports,
                )?
            } else {
                vec![]
            };
            Ok((reports, fixes))
        })
    }
}

impl<T: Send + 'static> Job<T> {
    pub fn spawn(
        db: Database,
        compute: impl FnOnce(&Database) -> crate::Result<T> + Send + 'static,
    ) -> Self {
        let cancel = db.cancellation_token();
        let (send, result) = unbounded();
        thread::spawn(move || {
            let checked = catch_unwind(AssertUnwindSafe(|| {
                db.attach(|db| compute(db).map_err(|error| error.to_string()))
            }));
            // Release the snapshot before the loop can apply pending Salsa writes.
            drop(db);
            let outcome = match checked {
                Ok(result) => result,
                Err(panic) if panic.is::<salsa::Cancelled>() => Err("Check cancelled".into()),
                Err(_) => Err("Analysis worker panicked".into()),
            };
            let _ = send.send(outcome);
        });
        Self { cancel, result }
    }
}

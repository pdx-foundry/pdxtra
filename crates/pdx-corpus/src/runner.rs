//! Prepare inputs in dependency order and overlap their independent mutation runs.
use super::{Input, mutations};
use pdx_analysis::{Database, Project};
use std::{
    io::{self, Write},
    sync::{Arc, Mutex, mpsc},
    thread,
};

enum Line {
    Output(String),
    Error(String),
}

impl Line {
    fn print(self) -> io::Result<()> {
        match self {
            Self::Output(text) => writeln!(io::stdout().lock(), "{text}"),
            Self::Error(text) => writeln!(io::stderr().lock(), "{text}"),
        }
    }
}

#[derive(Clone, Default)]
pub(super) struct Report(Option<mpsc::Sender<Line>>);

impl Report {
    pub fn line(&self, line: impl Into<String>) {
        self.send(Line::Output(line.into()));
    }

    pub fn error(&self, message: String) {
        self.send(Line::Error(message));
    }

    fn send(&self, line: Line) {
        if let Some(output) = &self.0 {
            // A disconnected printer is reported when the runner joins it.
            let _ = output.send(line);
        }
    }
}

pub(super) struct Prepared {
    pub db: Database,
    pub project: Project,
    pub passed: bool,
}

impl Prepared {
    fn mutate(mut self, input: &Input, seed: u64, report: Report) -> bool {
        mutations::run(input, seed, &mut self.db, self.project, report)
    }
}

pub(super) fn run(
    inputs: &[Input],
    seed: Option<u64>,
    mut prepare: impl FnMut(&Input, &Report) -> Result<Option<Prepared>, String>,
) -> Result<bool, String> {
    // A stream per input keeps output and errors together, including when
    // redirected to one file. Later inputs cannot overtake earlier ones.
    let (reports, streams): (Vec<_>, Vec<_>) = inputs
        .iter()
        .map(|_| {
            let (send, receive) = mpsc::channel();
            (Report(Some(send)), receive)
        })
        .unzip();
    thread::scope(|scope| {
        let printer = scope.spawn(move || {
            for lines in streams {
                for line in lines {
                    line.print()?;
                }
            }
            Ok::<_, io::Error>(())
        });
        let batches = inputs.iter().zip(reports);
        let checked = if let Some(seed) = seed
            && thread::available_parallelism().is_ok_and(|n| n.get() >= 8)
        {
            parallel(batches, seed, prepare)
        } else {
            let mut passed = true;
            for (input, report) in batches {
                if let Some(project) = prepare(input, &report)? {
                    passed &= project.passed;
                    if let Some(seed) = seed {
                        passed &= project.mutate(input, seed, report);
                    }
                }
            }
            Ok(passed)
        };
        let printed = printer.join();
        let passed = checked?;
        printed
            .map_err(|_| "Corpus report worker failed")?
            .map_err(|error| format!("Cannot print the corpus report: {error}"))?;
        Ok(passed)
    })
}

fn parallel<'a>(
    inputs: impl Iterator<Item = (&'a Input, Report)>,
    seed: u64,
    mut prepare: impl FnMut(&Input, &Report) -> Result<Option<Prepared>, String>,
) -> Result<bool, String> {
    thread::scope(|scope| {
        // Only two projects run at once. A zero-capacity queue keeps
        // preparation at most one input ahead of the workers.
        let (send, jobs) = mpsc::sync_channel::<(&Input, Prepared, Report)>(0);
        let jobs = Arc::new(Mutex::new(jobs));
        let mut workers = Vec::new();
        for _ in 0..2 {
            let jobs = jobs.clone();
            workers.push(scope.spawn(move || {
                let mut passed = true;
                loop {
                    let job = jobs.lock().unwrap().recv();
                    let Ok((input, project, report)) = job else {
                        break;
                    };
                    passed &= project.mutate(input, seed, report);
                }
                passed
            }));
        }
        drop(jobs);

        // Close the queue and join every worker even after a load error.
        let mut error = None;
        let mut passed = true;
        for (input, report) in inputs {
            let project = match prepare(input, &report) {
                Ok(Some(project)) => project,
                Ok(None) => continue,
                Err(reason) => {
                    error = Some(reason);
                    break;
                }
            };
            passed &= project.passed;
            if send.send((input, project, report)).is_err() {
                break;
            }
        }
        drop(send);
        for worker in workers {
            if let Ok(ok) = worker.join() {
                passed &= ok;
            } else {
                error.get_or_insert_with(|| "Mutation worker failed".into());
            }
        }
        error.map_or(Ok(passed), Err)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn inputs() -> [Input; 3] {
        ["first", "second", "third"].map(|id| Input {
            id,
            root: Default::default(),
            identity: id.into(),
        })
    }

    #[test]
    fn a_failed_mutation_run_fails_the_batch_and_preparation_continues() {
        let mut prepared = Vec::new();
        let result = parallel(
            inputs().iter().map(|i| (i, Report::default())),
            81,
            |input, _| {
                prepared.push(input.id);
                if input.id != "first" {
                    return Ok(None);
                }
                // A complete input with no scoped keys must fail the coverage check.
                let db = Database::default();
                let project = Project::builder("src/mod.pdx".into(), vec![], pdx_rules::bundled())
                    .complete(true)
                    .new(&db);
                Ok(Some(Prepared {
                    db,
                    project,
                    passed: true,
                }))
            },
        );
        assert_eq!(result, Ok(false));
        assert_eq!(prepared, ["first", "second", "third"]);
    }

    #[test]
    fn a_load_error_closes_pending_report_streams() {
        let result = run(&inputs(), Some(81), |input, _| Err(input.identity.clone()));
        assert_eq!(result, Err("first".into()));
    }
}

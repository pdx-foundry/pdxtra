use crate::{
    Encoding, Result, notify,
    publish::{Reports, Session, manifest_diagnostics},
    sync::DocumentSync,
    worker::{self, Check, Load, Loaded, Model},
};
use crossbeam_channel::{Receiver, Sender, at, never, select_biased, unbounded};
use lsp_server::{Connection, ErrorCode, Message, Request, RequestId, Response};
use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

mod actions;
mod download;
mod requests;
use download::Download;
pub const APPLY_FIX: &str = "pdxtra.applyFix";
pub const DOWNLOAD: &str = "pdxtra.downloadRules";

const EDIT_DELAY: Duration = Duration::from_millis(10);

enum Completion {
    Full,
    MissingDependency,
    InvalidConfiguration,
}

pub struct Server<'a> {
    connection: &'a Connection,
    encoding: Encoding,
    session: Session,
    sync: Option<DocumentSync>,
    loader: Sender<Load>,
    loading: Option<Receiver<Loaded>>,
    model: Option<Model>,
    check: Option<Check>,
    requests: requests::Requests,
    refresh_id: u64,
    due: Option<Instant>,
    reload: bool,
    pending: BTreeSet<PathBuf>,
    // Replay disk changes that raced either scan, even if already checked locally.
    during_load: BTreeSet<PathBuf>,
    waiters: BTreeSet<RequestId>,
    action_literals: bool,
    fixes: actions::Fixes,
    download: Option<Download>,
    download_token: i32,
    progress: Progress,
    completion: Option<Completion>,
    warnings: Vec<String>,
    rules: Option<Value>,
    game_version: Option<String>,
}

impl<'a> Server<'a> {
    pub fn new(
        connection: &'a Connection,
        session: Session,
        encoding: Encoding,
        progress: bool,
        action_literals: bool,
        sync: Option<DocumentSync>,
    ) -> Self {
        Self {
            connection,
            encoding,
            loader: worker::loader(session.workspace.root.clone()),
            session,
            sync,
            requests: Default::default(),
            refresh_id: 0,
            loading: None,
            model: None,
            check: None,
            due: Some(Instant::now()),
            reload: true,
            pending: BTreeSet::new(),
            during_load: BTreeSet::new(),
            waiters: BTreeSet::new(),
            action_literals,
            fixes: Default::default(),
            download: None,
            download_token: 0,
            progress: Progress::new(progress),
            completion: None,
            warnings: Vec::new(),
            rules: None,
            game_version: None,
        }
    }

    pub fn run(mut self) -> Result<()> {
        if let Some(sync) = &mut self.sync {
            sync.update(
                self.connection,
                &self.session.workspace,
                None,
                self.session.plain_files,
            )?;
        }
        loop {
            if self.due.is_none() && (self.model.is_some() || self.loading.is_none()) {
                self.requests.start(
                    self.connection,
                    self.model.as_ref(),
                    &self.session,
                    self.encoding,
                    self.sync.as_ref().is_some_and(|s| !s.pending.is_empty()),
                )?;
            }
            let response = self.requests.receiver();
            let verified = self.fixes.verification();
            let checked = self.check.as_ref().map_or_else(never, |c| c.result.clone());
            // Finish a local pass before promoting even a fast cache hit.
            let loading = if self.check.is_none() && self.due.is_none() {
                self.loading.clone().unwrap_or_else(never)
            } else {
                never()
            };
            let timer = if self.check.is_none() && self.requests.idle() {
                self.due.map_or_else(never, at)
            } else {
                never()
            };

            let installed = self
                .download
                .as_ref()
                .map_or_else(never, Download::completion);
            if self.download.is_none()
                && self.loading.is_none()
                && self.due.is_none()
                && self.check.is_none()
            {
                for id in std::mem::take(&mut self.waiters) {
                    self.connection
                        .sender
                        .send(Response::new_ok(id, Value::Null).into())?;
                }
            }

            select_biased! {
                recv(self.connection.receiver) -> message => {
                    if self.handle(message?)? {
                        return Ok(());
                    }
                }
                recv(verified) -> result => self.apply_verified_fix(result.unwrap_or(false))?,
                recv(response) -> result => self.requests.finish(self.connection, result?)?,
                recv(installed) -> result => self.finish_download(result)?,
                recv(checked) -> result => self.checked(result?)?,
                recv(loading) -> event => self.loaded(event?)?,
                recv(timer) -> _ => self.start()?,
            }
        }
    }

    fn handle(&mut self, message: Message) -> Result<bool> {
        match message {
            Message::Request(r) if r.method == "shutdown" => {
                if let Some(job) = &mut self.download {
                    job.cancel();
                    let result = job.result.recv();
                    self.finish_download(result)?;
                }
                self.progress.end(self.connection)?;
                if let Some(check) = &self.check {
                    check.cancel.cancel();
                }
                for id in std::mem::take(&mut self.waiters) {
                    self.reply_cancelled(id)?;
                }
                self.requests
                    .invalidate(self.connection, ErrorCode::RequestCanceled)?;
                self.connection.handle_shutdown(&r)?;
                return Ok(true);
            }
            Message::Request(r) if r.method == "pdxtra/waitForDiagnostics" => {
                self.waiters.insert(r.id);
            }
            Message::Request(r) if r.method == "textDocument/codeAction" => {
                let actions = self.actions(&r.params);
                self.connection
                    .sender
                    .send(Response::new_ok(r.id, actions).into())?;
            }
            Message::Request(r) if r.method == "workspace/executeCommand" => {
                if r.params["command"] == APPLY_FIX {
                    self.apply_fix(r)?;
                } else {
                    self.execute(r)?;
                }
            }
            Message::Response(r) if self.fixes.awaits(&r.id) => self.finish_fix(r)?,
            Message::Response(r) if self.download.as_ref().is_some_and(|d| d.awaits(&r.id)) => {
                self.download
                    .as_mut()
                    .unwrap()
                    .acknowledge(self.connection, r.response_result.is_ok())?;
            }
            Message::Notification(n) if n.method == "window/workDoneProgress/cancel" => {
                if let Some(job) = &mut self.download {
                    job.cancel_progress(&n.params["token"]);
                }
            }
            Message::Request(r) => self.requests.enqueue(self.connection, r, &self.session)?,
            Message::Response(r)
                if self
                    .sync
                    .as_mut()
                    .is_some_and(|sync| sync.pending.remove(&r.id)) =>
            {
                if let Err(error) = r.response_result {
                    self.session.sync_failed = true;
                    self.requests
                        .invalidate(self.connection, ErrorCode::ContentModified)?;
                    self.error(format!(
                        "The editor rejected document sync. Unsaved changes may be missing. Restart the language server to retry. {}",
                        error.message
                    ))?;
                }
            }
            Message::Response(r) => self.progress.response(self.connection, r)?,
            Message::Notification(n) if n.method == "exit" => {
                return Err("Session ended without shutdown".into());
            }
            Message::Notification(n) if n.method == "$/cancelRequest" => {
                if let Ok(id) = serde_json::from_value::<RequestId>(n.params["id"].clone()) {
                    if self.waiters.remove(&id)
                        || self.requests.cancel(&id)
                        || self.fixes.cancel(self.connection, &id)?
                    {
                        self.reply_cancelled(id)?;
                    } else if let Some(job) = &mut self.download
                        && job.id == id
                    {
                        job.cancel();
                    }
                }
            }
            Message::Notification(n) => match self.session.apply(self.encoding, n) {
                Ok(paths) => self.changed(paths)?,
                Err(error) => {
                    self.session.sync_failed = true;
                    self.requests
                        .invalidate(self.connection, ErrorCode::ContentModified)?;
                    self.error(error.to_string())?;
                }
            },
        }
        Ok(false)
    }

    fn reply_cancelled(&self, id: RequestId) -> Result<()> {
        let response = Response::new_err(
            id,
            ErrorCode::RequestCanceled as i32,
            "Request cancelled".into(),
        );
        self.connection.sender.send(response.into())?;
        Ok(())
    }

    fn changed(&mut self, paths: Vec<PathBuf>) -> Result<()> {
        if paths.is_empty() {
            return Ok(());
        }
        self.fixes.invalidate();
        let mut source_changed = false;
        if let Some(check) = &self.check {
            check.cancel.cancel();
        }
        for path in paths {
            // A watcher may report only the directory when a whole subtree appears.
            // Rediscover its files so the editor can send their unsaved changes.
            if path == Path::new("pdx.toml")
                || path == Path::new("descriptor.mod")
                || (path.starts_with(".pdx/builds")
                    && path.extension().is_some_and(|ext| ext == "json"))
                || (!self.session.open.contains_key(&path)
                    && pdx_project::is_input_directory(&self.session.workspace.root, &path))
            {
                self.reload = true;
            }
            if let Some(model) = &self.model
                && let Some(project) = model.project
            {
                source_changed |= pdx_project::is_source_path(
                    &model.db,
                    project,
                    &self.session.workspace.root,
                    &path,
                );
            } else {
                source_changed = true;
            }
            if self.loading.is_some() {
                self.during_load.insert(path.clone());
            }
            self.pending.insert(path);
        }
        if self.reload || source_changed {
            self.requests
                .invalidate(self.connection, ErrorCode::ContentModified)?;
        }
        self.due = Some(Instant::now() + EDIT_DELAY);
        Ok(())
    }

    fn start(&mut self) -> Result<()> {
        self.due = None;
        if self.reload {
            self.reload = false;
            self.completion = None;
            self.game_version = None;
            self.warnings.clear();
            self.rules = None;
            self.model = None;
            self.pending.clear();
            self.during_load.clear();
            self.progress.end(self.connection)?;
            let (events, receiver) = unbounded();
            self.loading = Some(receiver);
            self.loader.send(Load {
                manifest: self.session.text(Path::new("pdx.toml")),
                descriptor: self.session.text(Path::new("descriptor.mod")),
                events,
            })?;
            return Ok(());
        }

        let Some(model) = &mut self.model else {
            return Ok(());
        };
        let mut errors = Vec::new();
        if let Some(project) = model.project {
            let mut membership_changed = false;
            // A later watch or open event will retry an unreadable file.
            for path in &self.pending {
                let text = self.session.text(path);
                let count = project.files(&model.db).len();
                if let Err(error) = pdx_project::update_file(
                    &mut model.db,
                    project,
                    &self.session.workspace.root,
                    path,
                    text,
                ) {
                    errors.push(format!("{}: {error}", path.display()));
                }
                membership_changed |= project.files(&model.db).len() != count;
            }
            if membership_changed && let Some(sync) = &mut self.sync {
                sync.update(
                    self.connection,
                    &self.session.workspace,
                    Some(model),
                    self.session.plain_files,
                )?;
            }
        }
        self.pending.clear();
        self.check = Some(Check::start(model, &self.session, self.encoding));
        for message in errors {
            self.error(message)?;
        }
        Ok(())
    }

    fn loaded(&mut self, event: Loaded) -> Result<()> {
        let mut reports = Reports::new();
        let (db, project) = match event {
            Loaded::Rules(rules) => {
                self.rules = Some(rules);
                return Ok(());
            }
            Loaded::Warning(message) => {
                self.warnings.push(message.clone());
                return notify(
                    self.connection,
                    "window/logMessage",
                    json!({"type":2,"message":message}),
                );
            }
            Loaded::Reduced(reason) => return self.status(true, &reason),
            Loaded::Dependencies(version) => {
                self.game_version = Some(version);
                return self
                    .progress
                    .report(self.connection, "Loading dependencies");
            }
            Loaded::Local(db, project) => {
                self.status(
                    true,
                    "Loading Stellaris and dependencies. Checks are incomplete.",
                )?;
                self.progress.request_token(self.connection)?;
                (db, Some(project))
            }
            Loaded::Finished(db, project, config) => {
                self.loading = None;
                self.completion = match project {
                    None => Some(Completion::InvalidConfiguration),
                    Some(p) if *p.missing_dependency(&db) => Some(Completion::MissingDependency),
                    Some(p) if p.vanilla(&db).is_some() => Some(Completion::Full),
                    _ => None,
                };
                let manifest = self.session.workspace.root.join("pdx.toml");
                let (config, other): (Vec<_>, Vec<_>) =
                    config.into_iter().partition(|d| d.path == manifest);
                for d in other {
                    self.error(d.message)?;
                }
                manifest_diagnostics(
                    manifest,
                    config,
                    self.session.text(Path::new("pdx.toml")),
                    self.encoding,
                    &mut reports,
                );
                (db, project)
            }
            Loaded::Failed(message) => {
                self.loading = None;
                self.reload = self.model.is_none();
                self.progress.end(self.connection)?;
                self.status(true, "Project loading failed. Checks are incomplete.")?;
                return self.error(message);
            }
        };
        let model = Model {
            db,
            project,
            config: reports,
        };
        if let Some(sync) = &mut self.sync {
            sync.update(
                self.connection,
                &self.session.workspace,
                Some(&model),
                self.session.plain_files,
            )?;
        }
        self.model = Some(model);
        self.pending.extend(self.session.open.keys().cloned());
        self.pending.extend(self.during_load.iter().cloned());
        if self.loading.is_none() {
            self.during_load.clear();
        }
        self.due = Some(Instant::now());
        Ok(())
    }

    fn checked(&mut self, result: worker::Checked) -> Result<()> {
        self.check = None;
        // Any accepted change schedules the next pass, including changes to other files.
        // A finished result can already be queued when the cancellation arrives.
        if !self.pending.is_empty() {
            return Ok(());
        }

        match result {
            Ok((reports, fixes)) => {
                self.fixes.replace(fixes);
                self.session.publish(self.connection, reports)?;
                // A change to a definition or rule can affect other open files.
                for (feature, supported) in [
                    ("semanticTokens", self.session.refresh_tokens),
                    ("inlayHint", self.session.refresh_hints),
                ] {
                    if !supported || self.session.open.is_empty() {
                        continue;
                    }
                    self.refresh_id += 1;
                    let request = Request::new(
                        format!("refresh-{}", self.refresh_id).into(),
                        format!("workspace/{feature}/refresh"),
                        Value::Null,
                    );
                    self.connection.sender.send(request.into())?;
                }
                match self.completion.take() {
                    Some(Completion::Full) => self.status(false, "Full checks complete.")?,
                    Some(Completion::InvalidConfiguration) => self.status(
                        true,
                        "Invalid project configuration. Checks are incomplete.",
                    )?,
                    Some(Completion::MissingDependency) => self.status(
                        true,
                        "A dependency is unavailable. Reference checks are incomplete.",
                    )?,
                    None => {}
                }
            }
            Err(message) => {
                if self.completion.is_some() {
                    self.status(true, "Project check failed. Checks are incomplete.")?;
                }
                self.error(message)?;
            }
        }
        if self.loading.is_none() {
            self.progress.end(self.connection)?;
        }
        Ok(())
    }

    fn status(&self, reduced: bool, reason: &str) -> Result<()> {
        notify(
            self.connection,
            "pdxtra/status",
            json!({"reduced":reduced,"reason":reason,"gameVersion":self.game_version,"rules":self.rules,"warnings":self.warnings}),
        )
    }

    fn error(&self, message: String) -> Result<()> {
        notify(
            self.connection,
            "window/showMessage",
            json!({"type":1,"message":message}),
        )
    }
}

// A client must accept window/workDoneProgress/create before the first report.
struct Progress {
    enabled: bool,
    token: i32,
    pending: bool,
    active: bool,
    message: &'static str,
}

impl Progress {
    fn new(enabled: bool) -> Self {
        Self {
            enabled,
            token: 1,
            pending: false,
            active: false,
            message: "",
        }
    }

    fn request_token(&mut self, connection: &Connection) -> Result<()> {
        if self.enabled {
            self.token += 1;
            self.pending = true;
            self.message = "Loading Stellaris";
            connection.sender.send(
                Request::new(
                    self.token.into(),
                    "window/workDoneProgress/create".into(),
                    json!({"token":self.token}),
                )
                .into(),
            )?;
        }
        Ok(())
    }

    fn response(&mut self, connection: &Connection, response: Response) -> Result<()> {
        if self.pending && response.id == self.token.into() {
            self.pending = false;
            self.active = response.response_result.is_ok();
            self.send(
                connection,
                json!({"kind":"begin","title":"Checking project","message":self.message}),
            )?;
        }
        Ok(())
    }

    fn report(&mut self, connection: &Connection, message: &'static str) -> Result<()> {
        self.message = message;
        self.send(connection, json!({"kind":"report","message":message}))
    }

    fn end(&mut self, connection: &Connection) -> Result<()> {
        self.send(connection, json!({"kind":"end"}))?;
        self.pending = false;
        self.active = false;
        Ok(())
    }

    fn send(&self, connection: &Connection, value: Value) -> Result<()> {
        if self.active {
            notify(
                connection,
                "$/progress",
                json!({"token":self.token,"value":value}),
            )?;
        }
        Ok(())
    }
}

fn editable_source(
    db: &pdx_analysis::Database,
    project: pdx_analysis::Project,
    root: &Path,
    relative: &Path,
) -> std::io::Result<bool> {
    let path = root.join(relative);
    if !pdx_project::is_source_path(db, project, root, relative)
        || path.canonicalize()? != path
        || project
            .libraries(db)
            .filter_map(|lib| lib.sources.as_ref())
            .any(|provider| path.starts_with(&provider.root))
    {
        return Ok(false);
    }

    // Opening without create or truncate checks the effective user and ACLs.
    // A hard link could also be an installed file or a second project document.
    let metadata = path.metadata()?;
    #[cfg(unix)]
    if std::os::unix::fs::MetadataExt::nlink(&metadata) != 1 {
        return Ok(false);
    }
    Ok(metadata.is_file()
        && !metadata.permissions().readonly()
        && std::fs::File::options().write(true).open(&path).is_ok())
}

#[cfg(test)]
mod tests;

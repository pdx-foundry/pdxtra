use super::*;
use gen_lsp_types::{Range, Uri};
use pdx_install::{Install, Installer};
use pdx_project::RulePin;

type Outcome = std::result::Result<(), String>;

enum Token {
    Disabled,
    Pending(i32),
    Active(Value),
}

pub(super) struct Download {
    pub id: RequestId,
    token: Token,
    pub result: Receiver<Outcome>,
    installer: Installer,
    cancelled: bool,
}

impl Download {
    // Even a fast local mirror may finish before the client accepts the token.
    pub fn completion(&self) -> Receiver<Outcome> {
        if matches!(self.token, Token::Pending(_)) && !self.cancelled {
            never()
        } else {
            self.result.clone()
        }
    }

    pub fn cancel(&mut self) {
        self.cancelled = true;
        self.installer.cancel();
    }

    pub fn awaits(&self, id: &RequestId) -> bool {
        matches!(self.token, Token::Pending(token) if *id == token.into())
    }

    pub fn acknowledge(&mut self, connection: &Connection, accepted: bool) -> Result<()> {
        if let Token::Pending(token) = self.token {
            self.token = if accepted {
                Token::Active(json!(token))
            } else {
                Token::Disabled
            };
            self.begin(connection)?;
        }
        Ok(())
    }

    pub fn cancel_progress(&mut self, token: &Value) {
        if matches!(&self.token, Token::Active(active) if active == token) {
            self.cancel();
        }
    }

    fn begin(&self, connection: &Connection) -> Result<()> {
        self.progress(
            connection,
            json!({"kind":"begin","title":"Install pinned rules","cancellable":true}),
        )?;
        self.progress(
            connection,
            json!({"kind":"report","message":"Downloading and checking rules","cancellable":true}),
        )
    }

    fn progress(&self, connection: &Connection, value: Value) -> Result<()> {
        if let Token::Active(token) = &self.token {
            notify(
                connection,
                "$/progress",
                json!({"token":token,"value":value}),
            )?;
        }
        Ok(())
    }
}

impl Server<'_> {
    // Resolve from the editor overlay again at execution time. A command may
    // outlive its diagnostic, and its arguments must never select a store path.
    fn missing_pin(&self) -> Option<(RulePin, &gen_lsp_types::Diagnostic)> {
        if self.reload || self.download.is_some() {
            return None;
        }
        let root = &self.session.workspace.root;
        let diagnostics = self.model.as_ref()?.config.get(&root.join("pdx.toml"))?;
        let (diagnostic, revision) = diagnostics.iter().find_map(|d| {
            let revision = d.data.as_ref()?["missingRuleRevision"].as_str()?;
            Some((d, revision))
        })?;
        let text = self.session.text(Path::new("pdx.toml"));
        let pin = pdx_project::rule_pin(root, text.as_deref()).ok()??;
        if revision != pin.revision || pin.directory.try_exists().ok()? {
            return None;
        }
        Some((pin, diagnostic))
    }

    pub(super) fn actions(&self, params: &Value) -> Value {
        let context = &params["context"];
        if context["only"]
            .as_array()
            .is_some_and(|kinds| !kinds.iter().any(|k| k == "quickfix"))
        {
            return json!([]);
        }
        let workspace = &self.session.workspace;
        let Ok(uri) = Uri::from_file_path(workspace.client_root.join("pdx.toml")) else {
            return json!([]);
        };
        if params["textDocument"]["uri"] != json!(uri) {
            return json!([]);
        }
        let Ok(range) = serde_json::from_value::<Range>(params["range"].clone()) else {
            return json!([]);
        };
        let Some((pin, diagnostic)) = self.missing_pin() else {
            return json!([]);
        };
        if range.end < diagnostic.range.start || range.start > diagnostic.range.end {
            return json!([]);
        }
        let title = "Download this rule revision";
        let command = json!({"title":title,"command":DOWNLOAD,"arguments":[pin.revision]});
        if !self.action_literals {
            return json!([command]);
        }
        json!([{"title":title,"kind":"quickfix","diagnostics":[diagnostic],"command":command}])
    }

    pub(super) fn execute(&mut self, request: Request) -> Result<()> {
        let params = request.params;
        let pin = self.missing_pin().map(|(pin, _)| pin).filter(|pin| {
            params["command"] == DOWNLOAD && params["arguments"] == json!([pin.revision])
        });
        let Some(pin) = pin else {
            let response = Response::new_err(
                request.id,
                ErrorCode::InvalidParams as i32,
                "No matching missing rule revision is available for download.".into(),
            );
            self.connection.sender.send(response.into())?;
            return Ok(());
        };

        let (send, result) = unbounded();
        let token = if !params["workDoneToken"].is_null() {
            Token::Active(params["workDoneToken"].clone())
        } else if self.progress.enabled {
            // Project checks use positive request IDs.
            self.download_token -= 1;
            self.connection.sender.send(
                Request::new(
                    self.download_token.into(),
                    "window/workDoneProgress/create".into(),
                    json!({"token":self.download_token}),
                )
                .into(),
            )?;
            Token::Pending(self.download_token)
        } else {
            Token::Disabled
        };
        let job = Download {
            id: request.id,
            token,
            installer: Installer::with_setup_timeout(Duration::from_secs(3)),
            cancelled: false,
            result,
        };
        job.begin(self.connection)?;
        let installer = job.installer.clone();
        std::thread::spawn(move || {
            let outcome = match installer.install(&pin) {
                Ok(Install::Installed | Install::Present) => Ok(()),
                Ok(Install::Rejected(errors)) => Err(errors
                    .iter()
                    .map(|d| format!("{}:{}: {}", d.path.display(), d.line, d.message))
                    .collect::<Vec<_>>()
                    .join("\n")),
                Err(error) => Err(format!(
                    "Cannot install rule revision {}: {error}",
                    pin.revision
                )),
            };
            let _ = send.send(outcome);
        });
        self.download = Some(job);
        Ok(())
    }

    pub(super) fn finish_download(
        &mut self,
        result: std::result::Result<Outcome, crossbeam_channel::RecvError>,
    ) -> Result<()> {
        let job = self.download.take().unwrap();
        job.progress(self.connection, json!({"kind":"end"}))?;
        match result.unwrap_or_else(|_| Err("Installer stopped".into())) {
            Ok(()) => self.changed(vec!["pdx.toml".into()])?,
            Err(_) if job.cancelled => return self.reply_cancelled(job.id),
            Err(message) => self.error(message)?,
        }
        self.connection
            .sender
            .send(Response::new_ok(job.id, Value::Null).into())?;
        Ok(())
    }
}

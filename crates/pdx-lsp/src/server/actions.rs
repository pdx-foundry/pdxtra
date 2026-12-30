use super::*;
use crate::publish::{Fix, uri};
use gen_lsp_types::{Diagnostic, Range, Uri};

#[derive(Default)]
pub(super) struct Fixes {
    generation: u64,
    current: Vec<Fix>,
    verifying: Option<(Request, Receiver<bool>)>,
    pending: Option<(RequestId, RequestId, u64)>,
}

impl Fixes {
    pub fn invalidate(&mut self) {
        self.current.clear();
    }

    pub fn replace(&mut self, fixes: Vec<Fix>) {
        self.generation += 1;
        self.current = fixes;
    }

    pub fn verification(&self) -> Receiver<bool> {
        self.verifying
            .as_ref()
            .map_or_else(never, |(_, ready)| ready.clone())
    }

    pub fn cancel(&mut self, connection: &Connection, id: &RequestId) -> Result<bool> {
        if self
            .verifying
            .as_ref()
            .is_some_and(|(request, _)| request.id == *id)
        {
            self.verifying = None;
            return Ok(true);
        }
        if let Some((apply, command, _)) = &self.pending
            && command == id
        {
            notify(connection, "$/cancelRequest", json!({"id": apply}))?;
        }
        Ok(false)
    }

    fn token(&self, index: usize) -> String {
        format!("{}-{}-{index}", std::process::id(), self.generation)
    }

    fn lookup(&self, request: &Request) -> Option<&Fix> {
        let [arg] = request.params["arguments"].as_array()?.as_slice() else {
            return None;
        };
        let token = arg.as_str()?;
        let index = token.rsplit_once('-')?.1.parse().ok()?;
        (self.token(index) == token).then(|| self.current.get(index))?
    }

    pub fn awaits(&self, id: &RequestId) -> bool {
        self.pending.as_ref().is_some_and(|(apply, ..)| apply == id)
    }
}

struct Selection<'a> {
    range: Range,
    diagnostics: &'a [Value],
}

impl Selection<'_> {
    fn includes(&self, diagnostic: &Diagnostic) -> bool {
        let range = diagnostic.range;
        if self.range.end < range.start || self.range.start > range.end {
            return false;
        }
        // IDEA can send an empty context. Use the server's current report in
        // that case. Other clients may omit diagnostic data on the round trip.
        let current = json!(diagnostic);
        self.diagnostics.is_empty()
            || self.diagnostics.iter().any(|d| {
                d["range"] == current["range"]
                    && d["code"] == current["code"]
                    && d["message"] == current["message"]
                    && (d["data"].is_null() || d["data"] == current["data"])
            })
    }
}

impl Server<'_> {
    pub(super) fn actions(&self, params: &Value) -> Vec<Value> {
        let context = &params["context"];
        if context["only"]
            .as_array()
            .is_some_and(|kinds| !kinds.iter().any(|k| k == "quickfix" || k == ""))
        {
            return vec![];
        }
        let (Ok(range), Ok(uri), Some(diagnostics)) = (
            serde_json::from_value::<Range>(params["range"].clone()),
            serde_json::from_value::<Uri>(params["textDocument"]["uri"].clone()),
            context["diagnostics"].as_array(),
        ) else {
            return vec![];
        };
        let Some(path) = self.session.relative(uri) else {
            return vec![];
        };
        if range.start > range.end {
            return vec![];
        }
        let selection = Selection { range, diagnostics };
        let action = |diagnostic: &Diagnostic, title: &str, command: &str, argument: &str| {
            let command = json!({"title":title,"command":command,"arguments":[argument]});
            if !self.action_literals {
                return command;
            }
            json!({"title":title,"kind":"quickfix","diagnostics":[diagnostic],"command":command})
        };

        if path == Path::new("pdx.toml") {
            if let Some((pin, diagnostic)) = self.missing_pin()
                && selection.includes(diagnostic)
            {
                return vec![action(
                    diagnostic,
                    "Download this rule revision",
                    DOWNLOAD,
                    &pin.revision,
                )];
            }
            return vec![];
        }

        self.fixes
            .current
            .iter()
            .enumerate()
            .filter_map(|(index, fix)| {
                if fix.path != path || !selection.includes(&fix.diagnostic) || !self.editable(fix) {
                    return None;
                }
                let token = self.fixes.token(index);
                Some(action(&fix.diagnostic, &fix.title, APPLY_FIX, &token))
            })
            .collect()
    }

    fn editable(&self, fix: &Fix) -> bool {
        let session = &self.session;
        if !session.apply_fixes
            || session.sync_failed
            || self.fixes.pending.is_some()
            || self.loading.is_some()
            || self.check.is_some()
            || self.due.is_some()
            || self.sync.as_ref().is_some_and(|s| !s.pending.is_empty())
        {
            return false;
        }
        let Some(model) = &self.model else {
            return false;
        };
        let Some(project) = model.project else {
            return false;
        };
        let Some((version, text)) = session.open.get(&fix.path) else {
            return false;
        };
        let root = &session.workspace.root;
        let path = root.join(&fix.path);
        if *version != fix.version
            || !editable_source(&model.db, project, root, &fix.path).unwrap_or(false)
        {
            return false;
        }

        // An external encoding change can precede its watcher notification.
        if fix.path.extension().is_some_and(|ext| ext == "yml") {
            return !session.hidden_boms.contains(&fix.path)
                && !text.starts_with('\u{feff}')
                && std::fs::read_to_string(path).is_ok_and(|disk| !disk.starts_with('\u{feff}'));
        }
        true
    }

    pub(super) fn apply_fix(&mut self, request: Request) -> Result<()> {
        // The command identifies a proposal from a single completed check.
        // Never accept a path, replacement or range supplied by the client.
        if self.fixes.verifying.is_some() || self.fixes.lookup(&request).is_none() {
            return self.stale_fix(request.id);
        }
        let Some(model) = &self.model else {
            return self.stale_fix(request.id);
        };
        let Some(project) = model.project else {
            return self.stale_fix(request.id);
        };
        let fingerprint = project.rules(&model.db).source_fingerprint;
        let root = self.session.workspace.root.clone();
        let manifest = self.session.text(Path::new("pdx.toml"));
        let (send, ready) = unbounded();
        self.fixes.verifying = Some((request, ready));
        // The pin store is outside the project watcher. Even an unchanged
        // revision can have new rule contents. Keep that read off the event loop.
        std::thread::spawn(move || {
            let valid = match pdx_project::rule_pin(&root, manifest.as_deref()) {
                Ok(Some(pin)) => pin
                    .load(&pin.directory)
                    .is_ok_and(|rules| rules.source_fingerprint == fingerprint),
                Ok(None) => pdx_rules::bundled().source_fingerprint == fingerprint,
                Err(_) => false,
            };
            let _ = send.send(valid);
        });
        Ok(())
    }

    fn stale_fix(&self, id: RequestId) -> Result<()> {
        let response = Response::new_err(
            id,
            ErrorCode::ContentModified as i32,
            "This fix is no longer available.".into(),
        );
        self.connection.sender.send(response.into())?;
        Ok(())
    }

    pub(super) fn apply_verified_fix(&mut self, valid: bool) -> Result<()> {
        let (request, _) = self.fixes.verifying.take().unwrap();
        let Some(fix) = self
            .fixes
            .lookup(&request)
            .filter(|fix| valid && self.editable(fix))
        else {
            return self.stale_fix(request.id);
        };
        let workspace = &self.session.workspace;
        let target = uri(&workspace.client_path(&workspace.root.join(&fix.path)))?;
        self.refresh_id += 1;
        let id = RequestId::from(format!("apply-{}", self.refresh_id));
        let apply = Request::new(
            id.clone(),
            "workspace/applyEdit".into(),
            json!({
                "label":fix.title, "edit":{"documentChanges":[{
                    "textDocument":{"uri":target, "version":fix.version},"edits":[fix.edit]
                }]}
            }),
        );
        self.fixes.pending = Some((id, request.id, self.fixes.generation));
        self.connection.sender.send(apply.into())?;
        Ok(())
    }

    pub(super) fn finish_fix(&mut self, response: Response) -> Result<()> {
        let (_, command, generation) = self.fixes.pending.take().unwrap();
        let applied = response
            .response_result
            .is_ok_and(|result| result["applied"] == true);
        if applied && generation == self.fixes.generation {
            // The editor may acknowledge before sending didChange.
            self.fixes.invalidate();
        }
        self.connection
            .sender
            .send(Response::new_ok(command, applied).into())?;
        Ok(())
    }
}

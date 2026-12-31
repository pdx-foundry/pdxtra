use crate::{Result, Workspace, literal_glob, worker::Model};
use lsp_server::{Connection, Request, RequestId};
use serde_json::{Value, json};
use std::{collections::BTreeSet, path::PathBuf};

pub fn completion_options() -> Value {
    json!({"triggerCharacters":[":"]})
}

#[derive(Default)]
pub struct DocumentSync {
    pub project_files: bool,
    pub sync: bool,
    pub actions: bool,
    pub completion: bool,
    pub hover: bool,
    pub inlay_hints: bool,
    pub definitions: bool,
    pub references: bool,
    pub rename: bool,
    pub symbols: bool,
    paths: BTreeSet<PathBuf>,
    generation: u64,
    pub tokens: Option<Value>,
    pub pending: BTreeSet<RequestId>,
}

impl DocumentSync {
    pub fn new(
        text: &Value,
        plain: bool,
        project_files: bool,
        tokens: Option<&crate::tokens::Legend>,
    ) -> Self {
        let dynamic = |feature: &str| text[feature]["dynamicRegistration"] == true;
        Self {
            sync: plain && dynamic("synchronization"),
            actions: dynamic("codeAction"),
            completion: dynamic("completion"),
            hover: dynamic("hover"),
            inlay_hints: dynamic("inlayHint"),
            definitions: dynamic("definition"),
            references: dynamic("references"),
            rename: dynamic("rename"),
            symbols: dynamic("documentSymbol"),
            project_files,
            tokens: tokens
                .filter(|_| dynamic("semanticTokens"))
                .map(|legend| legend.options()),
            ..Default::default()
        }
    }

    pub fn enabled(&self) -> bool {
        self.project_files || self.dynamic()
    }

    fn dynamic(&self) -> bool {
        self.sync
            || self.actions
            || self.completion
            || self.hover
            || self.inlay_hints
            || self.definitions
            || self.references
            || self.rename
            || self.symbols
            || self.tokens.is_some()
    }

    pub fn update(
        &mut self,
        connection: &Connection,
        workspace: &Workspace,
        model: Option<&Model>,
        plain: bool,
    ) -> Result<()> {
        // Always allow the client to repair a missing entry or invalid manifest.
        let mut paths = BTreeSet::from([workspace.root.join("pdx.toml")]);
        if let Some(model) = model
            && let Some(project) = model.project
        {
            paths.insert(project.entry(&model.db).clone());
            for file in project.files(&model.db) {
                let path = file.path(&model.db);
                // Dynamic definition clients also use projectFiles to distinguish
                // editable destinations from external files, even when sync is off.
                if plain
                    || (self.project_files && self.definitions)
                    || path.extension().is_some_and(|ext| ext == "pdx")
                {
                    paths.insert(workspace.root.join(path));
                }
            }
        } else if !self.project_files {
            paths.insert(workspace.root.join("src/mod.pdx"));
        }
        if paths == self.paths {
            return Ok(());
        }

        // Static-sync clients need exact paths, including removals after a reload.
        if self.project_files {
            let mut files = Vec::new();
            for path in &paths {
                match workspace.client_path(path).into_os_string().into_string() {
                    Ok(path) => files.push(path),
                    Err(_) => crate::notify(
                        connection,
                        "window/logMessage",
                        json!({
                            "type": 2, "message": format!("Cannot synchronize non-Unicode path {}", path.display())
                        }),
                    )?,
                }
            }
            crate::notify(connection, "pdxtra/projectFiles", json!({"paths":files}))?;
        }
        if self.dynamic() {
            self.register_changes(connection, workspace, &paths, plain)?;
        }
        self.paths = paths;
        Ok(())
    }

    fn register_changes(
        &mut self,
        connection: &Connection,
        workspace: &Workspace,
        paths: &BTreeSet<PathBuf>,
        plain: bool,
    ) -> Result<()> {
        // Give each path independent registrations so a change to the file list
        // never closes another document with an unsaved edit.
        self.generation += 1;
        let mut add = Vec::new();
        let mut remove = Vec::new();
        for path in paths.symmetric_difference(&self.paths) {
            if !plain
                && !path.ends_with("pdx.toml")
                && path.extension().is_none_or(|ext| ext != "pdx")
            {
                continue;
            }
            let pattern = literal_glob(&workspace.client_path(path));
            let source = !path.ends_with("pdx.toml");
            for (method, enabled) in [
                ("textDocument/didOpen", self.sync),
                ("textDocument/didChange", self.sync),
                ("textDocument/didClose", self.sync),
                ("textDocument/codeAction", self.actions),
                ("textDocument/hover", source && self.hover),
                ("textDocument/inlayHint", source && self.inlay_hints),
                ("textDocument/completion", source && self.completion),
                ("textDocument/definition", source && self.definitions),
                ("textDocument/references", source && self.references),
                ("textDocument/rename", source && self.rename),
                ("textDocument/documentSymbol", source && self.symbols),
                (
                    "textDocument/semanticTokens",
                    source && self.tokens.is_some(),
                ),
            ] {
                if !enabled {
                    continue;
                }
                let mut registration = json!({"id":format!("{method}:{pattern}"),"method":method});
                if paths.contains(path) {
                    let mut options = if method == "textDocument/semanticTokens" {
                        self.tokens.clone().unwrap()
                    } else if method == "textDocument/completion" {
                        completion_options()
                    } else {
                        json!({})
                    };
                    options["documentSelector"] = json!([{"scheme":"file","pattern":pattern}]);
                    if method == "textDocument/codeAction" {
                        options["codeActionKinds"] = json!(["quickfix"]);
                    }
                    if method == "textDocument/rename" {
                        options["prepareProvider"] = json!(true);
                    }
                    if method == "textDocument/didChange" {
                        options["syncKind"] = json!(2);
                    }
                    registration["registerOptions"] = options;
                    add.push(registration);
                } else {
                    remove.push(registration);
                }
            }
        }
        if !remove.is_empty() {
            let request = Request::new(
                format!("unsync-{}", self.generation).into(),
                "client/unregisterCapability".into(),
                json!({"unregisterations":remove}),
            );
            self.pending.insert(request.id.clone());
            connection.sender.send(request.into())?;
        }
        if !add.is_empty() {
            let request = Request::new(
                format!("sync-{}", self.generation).into(),
                "client/registerCapability".into(),
                json!({"registrations":add}),
            );
            self.pending.insert(request.id.clone());
            connection.sender.send(request.into())?;
        }
        Ok(())
    }
}

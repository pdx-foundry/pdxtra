use crate::{Result, Workspace, literal_glob, worker::Model};
use lsp_server::{Connection, Request, RequestId};
use serde_json::json;
use std::{collections::BTreeSet, path::PathBuf};

#[derive(Default)]
pub struct DocumentSync {
    paths: BTreeSet<PathBuf>,
    generation: u64,
    pub pending: BTreeSet<RequestId>,
}

impl DocumentSync {
    pub fn update(
        &mut self,
        connection: &Connection,
        workspace: &Workspace,
        model: Option<&Model>,
    ) -> Result<()> {
        // Always allow the client to repair a missing entry or invalid manifest.
        let mut paths = BTreeSet::from([workspace.root.join("pdx.toml")]);
        if let Some(model) = model
            && let Some(project) = model.project
        {
            paths.insert(project.entry(&model.db).clone());
            for file in project.files(&model.db) {
                paths.insert(workspace.root.join(file.path(&model.db)));
            }
        } else {
            paths.insert(workspace.root.join("src/mod.pdx"));
        }
        if paths == self.paths {
            return Ok(());
        }

        // Give each path independent registrations so a change to the file list
        // never closes another document with an unsaved edit.
        self.generation += 1;
        let mut add = Vec::new();
        let mut remove = Vec::new();
        for path in paths.symmetric_difference(&self.paths) {
            let pattern = literal_glob(&workspace.client_path(path));
            for method in [
                "textDocument/didOpen",
                "textDocument/didChange",
                "textDocument/didClose",
            ] {
                let mut registration = json!({"id":format!("{method}:{pattern}"),"method":method});
                if paths.contains(path) {
                    let mut options =
                        json!({"documentSelector":[{"scheme":"file","pattern":pattern}]});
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
        self.paths = paths;
        Ok(())
    }
}

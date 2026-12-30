mod publish;
mod server;
mod sync;
mod worker;

use gen_lsp_types::Uri;
use lsp_server::{Connection, ErrorCode, Message, Notification, Response};
use serde_json::{Value, json};
use std::{
    env,
    error::Error,
    path::{Path, PathBuf},
};

type Result<T> = std::result::Result<T, Box<dyn Error>>;

fn main() -> Result<()> {
    if env::args_os().nth(1).as_deref() == Some("--version".as_ref()) {
        println!("pdx-lsp {}", env!("CARGO_PKG_VERSION"));
        return Ok(());
    }

    let (connection, threads) = Connection::stdio();
    serve(&connection)?;
    drop(connection);
    threads.join()?;
    Ok(())
}

fn workspace(params: &Value) -> Result<PathBuf> {
    let uri = params
        .pointer("/workspaceFolders/0/uri")
        .and_then(Value::as_str)
        .or_else(|| params["rootUri"].as_str());
    match uri {
        Some(uri) => {
            let uri = Uri::parse(uri)?;
            if uri.scheme() != "file" {
                return Err("Expected a local workspace folder".into());
            }
            uri.to_file_path()
                .map_err(|_| "Expected a local workspace folder".into())
        }
        None => Ok(env::current_dir()?),
    }
}

#[derive(Clone)]
struct Workspace {
    root: PathBuf,
    client_root: PathBuf,
    start: PathBuf,
    subtree: PathBuf,
}

impl Workspace {
    fn discover(start: PathBuf, workspace_is_root: bool) -> Result<Self> {
        // An editor can identify a project by its .pdx files before it has a manifest.
        let root = if workspace_is_root {
            start.canonicalize()?
        } else {
            pdx_project::discover(&start)?
        };
        let subtree = start.canonicalize()?.strip_prefix(&root)?.to_owned();
        // Preserve aliases above the project, even when the editor opens src/.
        let client_root = start
            .ancestors()
            .find(|dir| dir.canonicalize().is_ok_and(|path| path == root))
            .map(Path::to_owned)
            .unwrap_or(
                Uri::from_file_path(&root)
                    .map_err(|_| "Invalid root")?
                    .to_file_path()
                    .map_err(|_| "Invalid root URI")?,
            );
        Ok(Self {
            root,
            client_root,
            start,
            subtree,
        })
    }

    fn relative(&self, path: &Path) -> Option<PathBuf> {
        // The workspace itself can also be a symlink to a project subdirectory.
        if let Ok(rest) = path.strip_prefix(&self.start) {
            return Some(self.subtree.join(rest));
        }
        Some(path.strip_prefix(&self.client_root).ok()?.to_owned())
    }

    fn client_path(&self, path: &Path) -> PathBuf {
        let Ok(relative) = path.strip_prefix(&self.root) else {
            return path.to_owned();
        };
        match relative.strip_prefix(&self.subtree) {
            Ok(rest) => self.start.join(rest),
            Err(_) => self.client_root.join(relative),
        }
    }
}

fn literal_glob(root: &Path) -> String {
    let mut pattern = String::new();
    for ch in root.to_string_lossy().chars() {
        match ch {
            std::path::MAIN_SEPARATOR => pattern.push('/'),
            '[' | ']' | '*' | '?' | '{' | '}' => pattern.extend(['[', ch, ']']),
            _ => pattern.push(ch),
        }
    }
    pattern
}

fn watch_glob(root: &Path) -> String {
    let mut pattern = literal_glob(root);
    if !pattern.ends_with('/') {
        pattern.push('/');
    }
    pattern.push_str("**/*");
    pattern
}

#[derive(Clone, Copy)]
enum Encoding {
    Utf8,
    Utf16,
}

fn serve(connection: &Connection) -> Result<()> {
    let (id, params) = connection.initialize_start()?;
    let encoding = if params
        .pointer("/capabilities/general/positionEncodings")
        .and_then(Value::as_array)
        .is_some_and(|list| list.iter().any(|v| v == "utf-8"))
    {
        Encoding::Utf8
    } else {
        Encoding::Utf16
    };
    let action_literals =
        params["capabilities"]["textDocument"]["codeAction"]["codeActionLiteralSupport"]
            .is_object();
    let action_provider = if action_literals {
        json!({"codeActionKinds":["quickfix"]})
    } else {
        json!(true)
    };
    let plain_files = params["initializationOptions"]["plainGameFiles"] != false;
    let dynamic = plain_files
        && params["capabilities"]["textDocument"]["synchronization"]["dynamicRegistration"] == true;
    let completion =
        params["capabilities"]["textDocument"]["completion"]["dynamicRegistration"] == true;
    let hover = params["capabilities"]["textDocument"]["hover"]["dynamicRegistration"] == true;
    let definitions =
        params["capabilities"]["textDocument"]["definition"]["dynamicRegistration"] == true;
    let references =
        params["capabilities"]["textDocument"]["references"]["dynamicRegistration"] == true;
    let symbols = &params["capabilities"]["textDocument"]["documentSymbol"];
    let dynamic_symbols = symbols["dynamicRegistration"] == true;
    let mut result = json!({
        "serverInfo": {"name":"pdx-lsp","version":env!("CARGO_PKG_VERSION")},
        "capabilities": {
            "positionEncoding": match encoding { Encoding::Utf8 => "utf-8", Encoding::Utf16 => "utf-16" },
            "codeActionProvider": action_provider,
            "workspaceSymbolProvider": true,
            "executeCommandProvider": {"commands":[server::DOWNLOAD]},
            "experimental": {"pdxtraProtocolVersion": 1, "workspaceIsProjectRoot": true}
        }
    });
    let project_files = params["initializationOptions"]["projectFiles"] == true;
    if project_files {
        result["capabilities"]["experimental"]["projectFiles"] = json!(true);
    }
    if !completion {
        result["capabilities"]["completionProvider"] = json!({});
    }
    if !hover {
        result["capabilities"]["hoverProvider"] = json!(true);
    }
    if !definitions {
        result["capabilities"]["definitionProvider"] = json!(true);
    }
    if !references {
        result["capabilities"]["referencesProvider"] = json!(true);
    }
    if !dynamic_symbols {
        result["capabilities"]["documentSymbolProvider"] = json!(true);
    }
    if !dynamic {
        result["capabilities"]["textDocumentSync"] = json!({"openClose":true,"change":2});
    }
    connection.initialize_finish(id, result)?;

    let show_error = |error: Box<dyn Error>| {
        notify(
            connection,
            "window/showMessage",
            json!({"type":1,"message":error.to_string()}),
        )
    };
    let workspace_is_root = params["initializationOptions"]["workspaceIsProjectRoot"] == true;
    match workspace(&params).and_then(|start| Workspace::discover(start, workspace_is_root)) {
        Ok(workspace) => {
            let watch = &params["capabilities"]["workspace"]["didChangeWatchedFiles"];
            if watch["dynamicRegistration"] == true {
                let glob = if watch["relativePatternSupport"] == true {
                    let root_uri =
                        Uri::from_file_path(&workspace.client_root).map_err(|_| "Invalid root")?;
                    json!({"baseUri": root_uri, "pattern": "**/*"})
                } else {
                    json!(watch_glob(&workspace.client_root))
                };
                let registration = json!({
                    "id": "pdx-project",
                    "method": "workspace/didChangeWatchedFiles",
                    "registerOptions": {"watchers": [{"globPattern": glob}]}
                });
                let request = lsp_server::Request::new(
                    1.into(),
                    "client/registerCapability".into(),
                    json!({"registrations": [registration]}),
                );
                connection.sender.send(request.into())?;
            }
            let progress = params["capabilities"]["window"]["workDoneProgress"] == true;
            let hides_bom = params["initializationOptions"]["hidesByteOrderMark"] == true;
            let mut session = publish::Session::new(workspace, plain_files, hides_bom);
            session.hierarchical_symbols = symbols["hierarchicalDocumentSymbolSupport"] == true;
            return server::Server::new(
                connection,
                session,
                encoding,
                progress,
                action_literals,
                sync::DocumentSync::new(
                    dynamic,
                    completion,
                    hover,
                    definitions,
                    references,
                    dynamic_symbols,
                    project_files,
                ),
            )
            .run();
        }
        Err(error) => show_error(error)?,
    }

    for message in &connection.receiver {
        match message {
            Message::Request(request) => {
                if connection.handle_shutdown(&request)? {
                    return Ok(());
                }
                let response =
                    Response::new_err(request.id, ErrorCode::MethodNotFound as i32, request.method);
                connection.sender.send(response.into())?;
            }
            Message::Notification(n) if n.method == "exit" => break,
            _ => {}
        }
    }
    Err("Session ended without shutdown".into())
}

fn notify(connection: &Connection, method: &str, params: Value) -> Result<()> {
    connection
        .sender
        .send(Notification::new(method.into(), params).into())?;
    Ok(())
}

#[test]
fn reject_non_file_workspace() {
    assert!(workspace(&json!({"rootUri":"https://localhost/project"})).is_err());
}

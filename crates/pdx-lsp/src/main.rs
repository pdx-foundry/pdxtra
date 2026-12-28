mod publish;

use gen_lsp_types::Uri;
use lsp_server::{Connection, ErrorCode, Message, Notification, Response};
use serde_json::{Value, json};
use std::{env, error::Error, path::PathBuf};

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
    connection.initialize_finish(
        id,
        json!({
            "capabilities": {
                "positionEncoding": match encoding { Encoding::Utf8 => "utf-8", Encoding::Utf16 => "utf-16" },
                "experimental": {"pdxtraProtocolVersion": 1}
            }
        }),
    )?;

    if let Err(error) = workspace(&params).and_then(|start| {
        let root = pdx_project::discover(&start)?;
        publish::project(connection, &root, encoding)
    }) {
        notify(
            connection,
            "window/showMessage",
            json!({"type":1,"message":error.to_string()}),
        )?;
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

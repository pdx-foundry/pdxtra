#[path = "../../pdx-install/tests/support/mod.rs"]
mod support;
use gen_lsp_types::Uri;
use lsp_server::Message;
use serde_json::{Value, json};
use std::{
    fs,
    io::{BufRead, BufReader},
    net::TcpListener,
    process::{Command, Stdio},
    time::{Duration, Instant},
};
use support::*;

#[derive(PartialEq)]
enum Case {
    Success,
    CommandOnly,
    Rejected,
    Timeout,
    Cancel,
    CancelRequest,
    CancelBeforeConnect,
}

#[test]
fn download_rechecks_the_project() {
    session(Case::Success);
}

#[test]
fn command_only_client_can_download_rules() {
    session(Case::CommandOnly);
}

#[test]
fn rejected_rules_identify_the_source() {
    session(Case::Rejected);
}

#[test]
fn timeout_keeps_the_diagnostic() {
    session(Case::Timeout);
}

#[test]
fn cancel_interrupts_a_stalled_server() {
    session(Case::Cancel);
}

#[test]
fn cancel_request_uses_client_progress_token() {
    session(Case::CancelRequest);
}

#[test]
fn cancel_while_another_installer_owns_the_lock() {
    session(Case::CancelBeforeConnect);
}

fn session(case: Case) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let store = root.join("store");
    let manifest = format!("[rules]\nrevision = \"{PIN}\"\n");
    fs::write(root.join("pdx.toml"), &manifest).unwrap();
    fs::create_dir(root.join("src")).unwrap();
    fs::write(root.join("src/mod.pdx"), "x: custom = {}\ny: other = {}").unwrap();
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_pdx-lsp"))
        .env("PDX_RULES_DIR", &store)
        .env(
            "PDX_RULES_URL",
            format!("http://{}/rules", server.local_addr().unwrap()),
        )
        .env(
            "PDX_RULES_TIMEOUT_SECS",
            if case == Case::Timeout { "1" } else { "15" },
        )
        .env("STELLARIS_PATH", root.join("game"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    let mut output = BufReader::new(child.stdout.take().unwrap());
    let mut send = |v: Value| {
        serde_json::from_value::<Message>(v)
            .unwrap()
            .write(&mut input)
            .unwrap()
    };
    let mut receive = || json!(Message::read(&mut output).unwrap().unwrap());
    let uri = Uri::from_file_path(root.join("pdx.toml")).unwrap();
    let mut capabilities = json!({"window":{"workDoneProgress":true}});
    let provider = if case == Case::CommandOnly {
        json!(true)
    } else {
        capabilities["textDocument"] = json!({"codeAction":{
            "codeActionLiteralSupport":{"codeActionKind":{"valueSet":["quickfix"]}}
        }});
        json!({"codeActionKinds":["quickfix"]})
    };
    send(json!({"id":1,"method":"initialize","params":{
        "rootUri":Uri::from_file_path(&root).unwrap(),"capabilities":capabilities
    }}));
    let init = receive();
    assert_eq!(init["id"], 1);
    assert_eq!(
        init["result"]["capabilities"]["codeActionProvider"],
        provider
    );
    send(json!({"method":"initialized","params":{}}));
    let report = loop {
        let event = receive();
        if event["method"] == "textDocument/publishDiagnostics" {
            break event["params"].clone();
        }
    };
    assert_eq!(report["uri"], json!(uri));
    let diagnostic = &report["diagnostics"][0];
    assert_eq!(diagnostic["code"], "invalid-rules");
    assert_eq!(diagnostic["data"]["missingRuleRevision"], PIN);
    assert_eq!(
        diagnostic["range"]["start"],
        json!({"line":1,"character":11})
    );
    let actions = json!({"id":2,"method":"textDocument/codeAction","params":{"textDocument":{"uri":uri},"range":diagnostic["range"],"context":{"diagnostics":[diagnostic]}}});
    send(actions.clone());
    let reply = loop {
        let event = receive();
        if event["id"] == 2 {
            break event;
        }
    };
    let fix = &reply["result"][0];
    let command = if case == Case::CommandOnly {
        fix
    } else {
        assert_eq!(fix["kind"], "quickfix");
        &fix["command"]
    };
    assert_eq!(command["command"], "pdxtra.downloadRules");
    assert_eq!(command["arguments"], json!([PIN]));
    // A disk edit can reach us before the file watcher notification.
    fs::write(
        root.join("pdx.toml"),
        manifest.replace(PIN, &"a".repeat(40)),
    )
    .unwrap();
    send(actions.clone());
    assert_eq!(receive()["result"], json!([]));
    send(json!({"id":6,"method":"workspace/executeCommand","params":command}));
    assert_eq!(receive()["error"]["code"], -32602);
    fs::write(root.join("pdx.toml"), &manifest).unwrap();
    server.set_nonblocking(true).unwrap();
    assert_eq!(
        server.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
    server.set_nonblocking(false).unwrap();
    let lock_path = store.join(format!(".{PIN}.lock"));
    let owner = (case == Case::CancelBeforeConnect).then(|| {
        fs::create_dir(&store).unwrap();
        let file = fs::File::create_new(&lock_path).unwrap();
        file.lock().unwrap();
        file
    });
    let mut command = command.clone();
    if case == Case::CancelRequest {
        command["workDoneToken"] = json!("client-token");
    }
    send(json!({"id":3,"method":"workspace/executeCommand","params":command}));
    let token = if case == Case::CancelRequest {
        json!("client-token")
    } else {
        let create = receive();
        assert_eq!(create["method"], "window/workDoneProgress/create");
        if matches!(case, Case::Success | Case::CommandOnly) {
            // Let the installer finish before acknowledging progress creation.
            respond_once(
                server.try_clone().unwrap(),
                archive(PIN, &[(RULE, VALID), (DOC, "test")]),
            )
            .join()
            .unwrap();
            let start = Instant::now();
            while !store.join(PIN).exists() {
                assert!(start.elapsed() < Duration::from_secs(5));
                std::thread::sleep(Duration::from_millis(10));
            }
        }
        send(json!({"id":create["id"],"result":null}));
        create["params"]["token"].clone()
    };
    let begin = receive();
    assert_eq!(begin["params"]["token"], token);
    assert_eq!(begin["params"]["value"]["kind"], "begin");
    assert_eq!(begin["params"]["value"]["cancellable"], true);
    assert_eq!(receive()["params"]["value"]["kind"], "report");
    let _stalled = match case {
        Case::Success | Case::CommandOnly | Case::CancelBeforeConnect => None,
        Case::Rejected => {
            respond_once(
                server,
                archive(PIN, &[(RULE, "\nunknown = {}"), (DOC, "test")]),
            )
            .join()
            .unwrap();
            None
        }
        Case::Timeout | Case::Cancel | Case::CancelRequest => {
            // A TCP accept can precede client setup. Wait for the complete
            // request before testing cancellation of a stalled response.
            let (stream, _) = server.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let mut lines = BufReader::new(&stream).lines();
            assert_eq!(
                lines.next().unwrap().unwrap(),
                format!("GET /rules/{PIN} HTTP/1.1")
            );
            while !lines.next().unwrap().unwrap().is_empty() {}
            Some(stream)
        }
    };
    let start = Instant::now();
    match case {
        Case::CancelBeforeConnect | Case::CancelRequest => {
            send(json!({"method":"$/cancelRequest","params":{"id":3}}));
        }
        Case::Cancel => {
            send(json!({"method":"window/workDoneProgress/cancel","params":{"token":token}}));
        }
        _ => {}
    }
    assert_eq!(receive()["params"]["value"]["kind"], "end");
    if case == Case::Timeout || case == Case::Rejected {
        let error = receive();
        assert_eq!(error["method"], "window/showMessage");
        let message = error["params"]["message"]
            .as_str()
            .unwrap()
            .replace('\\', "/");
        if case == Case::Rejected {
            assert!(message.contains("test.cwt:2:"), "{message}");
        } else {
            assert!(message.contains(PIN));
        }
    }
    let response = receive();
    assert_eq!(response["id"], 3);
    if matches!(
        case,
        Case::Cancel | Case::CancelRequest | Case::CancelBeforeConnect
    ) {
        assert_eq!(response["error"]["code"], -32800);
        assert!(start.elapsed() < Duration::from_secs(5));
    }
    if let Some(owner) = owner {
        assert!(lock_path.exists());
        drop(owner);
        fs::remove_file(lock_path).unwrap();
    }
    assert_eq!(fs::read_to_string(root.join("pdx.toml")).unwrap(), manifest);
    send(json!({"id":4,"method":"pdxtra/waitForDiagnostics"}));
    let mut cleared = false;
    let mut checked = false;
    loop {
        let event = receive();
        if event["id"] == 4 {
            break;
        }
        match event["method"].as_str().unwrap() {
            "pdxtra/status" => (),
            "textDocument/publishDiagnostics"
                if matches!(case, Case::Success | Case::CommandOnly) =>
            {
                let params = &event["params"];
                if params["uri"] == json!(uri) {
                    assert_eq!(params["diagnostics"], json!([]));
                    cleared = true;
                } else {
                    assert_eq!(params["diagnostics"].as_array().unwrap().len(), 1);
                    assert_eq!(params["diagnostics"][0]["code"], "unknown-kind");
                    checked = true;
                }
            }
            _ => panic!("{event}"),
        }
    }
    if matches!(case, Case::Success | Case::CommandOnly) {
        assert!(checked && cleared);
        assert!(store.join(PIN).join(RULE).is_file());
    } else {
        assert_eq!(fs::read_dir(store).unwrap().count(), 0);
        send(actions);
        assert_eq!(receive()["result"], reply["result"]);
    }
    send(json!({"id":5,"method":"shutdown"}));
    assert_eq!(receive()["id"], 5);
    send(json!({"method":"exit"}));
    drop(input);
    assert!(child.wait().unwrap().success());
}

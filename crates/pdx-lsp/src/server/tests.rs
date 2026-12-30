use super::*;
use lsp_server::Notification;
use pdx_analysis::Database;
use salsa::Database as _;

fn server(connection: &Connection) -> Server<'_> {
    let root = std::env::current_dir().unwrap();
    let workspace = crate::Workspace {
        root: root.clone(),
        client_root: root.clone(),
        start: root.clone(),
        subtree: PathBuf::new(),
    };
    let mut server = Server::new(
        connection,
        Session::new(workspace, true, false),
        Encoding::Utf16,
        false,
        false,
        None,
    );
    server.due = None;
    server.reload = false;
    let db = Database::default();
    let project =
        pdx_analysis::Project::builder(root.join("src/mod.pdx"), vec![], pdx_rules::bundled())
            .new(&db);
    server.model = Some(Model {
        db,
        project: Some(project),
        config: Reports::new(),
    });
    server
}

fn edit(server: &mut Server) {
    let uri = gen_lsp_types::Uri::from_file_path(server.session.workspace.root.join("src/mod.pdx"))
        .unwrap();
    let open = Notification::new(
        "textDocument/didOpen".into(),
        json!({
            "textDocument":{"uri":uri, "languageId":"pdx", "version":1, "text":""}
        }),
    );
    let paths = server.session.apply(server.encoding, open).unwrap();
    server.changed(paths).unwrap();
}

fn finish(server: &mut Server) -> worker::Checked {
    server
        .check
        .as_ref()
        .unwrap()
        .result
        .recv_timeout(Duration::from_secs(5))
        .unwrap()
}

fn notification(client: &Connection, method: &str) -> Value {
    let Message::Notification(n) = client.receiver.try_recv().unwrap() else {
        panic!()
    };
    assert_eq!(n.method, method);
    n.params
}

#[test]
fn edit_and_cancel_wait_while_providers_are_loading() {
    let (connection, client) = Connection::memory();
    let mut server = server(&connection);
    server.progress = Progress::new(true);
    server.loading = Some(never());
    let local = server.model.take().unwrap();
    server
        .loaded(Loaded::Local(local.db, local.project.unwrap()))
        .unwrap();
    assert_eq!(notification(&client, "pdxtra/status")["reduced"], true);
    let Message::Request(create) = client.receiver.try_recv().unwrap() else {
        panic!()
    };
    assert_eq!(create.method, "window/workDoneProgress/create");
    server
        .handle(Response::new_ok(create.id, Value::Null).into())
        .unwrap();
    let progress = || {
        let params = notification(&client, "$/progress");
        assert_eq!(params["token"], create.params["token"]);
        params["value"]["kind"].clone()
    };
    assert_eq!(progress(), "begin");
    server
        .handle(Request::new(42.into(), "pdxtra/waitForDiagnostics".into(), Value::Null).into())
        .unwrap();
    server
        .handle(Notification::new("$/cancelRequest".into(), json!({"id":42})).into())
        .unwrap();
    let Message::Response(cancelled) = client.receiver.try_recv().unwrap() else {
        panic!()
    };
    assert_eq!(cancelled.response_result.unwrap_err().code, -32800);

    edit(&mut server);
    let uri = gen_lsp_types::Uri::from_file_path(server.session.workspace.root.join("src/mod.pdx"))
        .unwrap();
    let change = Notification::new(
        "textDocument/didChange".into(),
        json!({
            "textDocument":{"uri":uri,"version":2},
            "contentChanges":[{"text":"probe: technology = { area = physics tier = 1 category = { computing } cost = 1 weight = 1 prerequisites = { tech_absent } }"}]
        }),
    );
    server.handle(change.into()).unwrap();
    server.start().unwrap();
    let result = finish(&mut server);
    server.checked(result).unwrap();
    let reduced = notification(&client, "textDocument/publishDiagnostics");
    assert_eq!(reduced["version"], 2);
    assert_eq!(reduced["diagnostics"], json!([]));

    server.loaded(Loaded::Dependencies("4.6.2".into())).unwrap();
    assert_eq!(progress(), "report");
    let db = Database::default();
    let project = pdx_analysis::Project::builder(
        server.session.workspace.root.join("src/mod.pdx"),
        vec![],
        pdx_rules::bundled(),
    )
    .vanilla(Some(Default::default()))
    .new(&db);
    server
        .loaded(Loaded::Finished(db, Some(project), vec![]))
        .unwrap();
    server.start().unwrap();
    let result = finish(&mut server);
    server.checked(result).unwrap();
    let full = notification(&client, "textDocument/publishDiagnostics");
    assert_eq!(full["version"], 2);
    assert!(
        full["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .any(|d| d["message"].as_str().unwrap().contains("tech_absent"))
    );
    let status = notification(&client, "pdxtra/status");
    assert_eq!(status["reduced"], false);
    assert_eq!(status["gameVersion"], "4.6.2");
    assert_eq!(progress(), "end");
}

#[test]
fn edit_interrupts_running_snapshot() {
    let (connection, client) = Connection::memory();
    let mut server = server(&connection);
    let (started, ready) = unbounded();
    let model = server.model.as_ref().unwrap();
    server.check = Some(Check::spawn(model.db.clone(), move |db| {
        started.send(()).unwrap();
        loop {
            db.unwind_if_revision_cancelled();
            std::thread::yield_now();
        }
    }));
    ready.recv_timeout(Duration::from_secs(5)).unwrap();
    edit(&mut server);
    let result = finish(&mut server);
    assert_eq!(result.as_ref().unwrap_err(), "Check cancelled");
    server.checked(result).unwrap();
    assert!(client.receiver.is_empty());
}

#[test]
fn queued_result_cannot_be_relabelled_after_edit() {
    let (connection, client) = Connection::memory();
    let mut server = server(&connection);
    server.start().unwrap();
    let stale = finish(&mut server).unwrap();
    assert!(!stale.0.is_empty());
    edit(&mut server);
    server.checked(Ok(stale)).unwrap();
    assert!(client.receiver.is_empty());
}

#[test]
fn panic_reports_one_error_and_next_edit_is_checked() {
    let (connection, client) = Connection::memory();
    let mut server = server(&connection);
    let model = server.model.as_ref().unwrap();
    server.check = Some(Check::spawn(model.db.clone(), |_| panic!("forced panic")));
    let result = finish(&mut server);
    server.checked(result).unwrap();
    assert_eq!(notification(&client, "window/showMessage")["type"], 1);
    assert!(client.receiver.is_empty());

    edit(&mut server);
    server.start().unwrap();
    let result = finish(&mut server);
    server.checked(result).unwrap();
    let report = notification(&client, "textDocument/publishDiagnostics");
    assert_eq!(report["version"], 1);
    assert_eq!(report["diagnostics"], json!([]));
    assert!(client.receiver.is_empty());
}

#[test]
fn failed_disk_read_does_not_block_other_edits_in_the_batch() {
    let (connection, client) = Connection::memory();
    let mut server = server(&connection);
    let unreadable = PathBuf::from("common/technology/\0.txt");
    server.changed(vec![unreadable]).unwrap();
    edit(&mut server);
    server.start().unwrap();
    assert_eq!(notification(&client, "window/showMessage")["type"], 1);
    assert!(server.pending.is_empty());
    let result = finish(&mut server);
    server.checked(result).unwrap();
    let report = notification(&client, "textDocument/publishDiagnostics");
    assert_eq!(report["version"], 1);
    assert_eq!(report["diagnostics"], json!([]));
}

#[test]
fn failed_provider_load_leaves_local_checks_available() {
    let (connection, client) = Connection::memory();
    let mut server = server(&connection);
    server.loading = Some(never());
    server
        .loaded(Loaded::Failed("Provider failed".into()))
        .unwrap();
    let status = notification(&client, "pdxtra/status");
    assert_eq!(status["reduced"], true);
    assert!(status["reason"].as_str().unwrap().contains("failed"));
    assert_eq!(notification(&client, "window/showMessage")["type"], 1);
    edit(&mut server);
    server.start().unwrap();
    let result = finish(&mut server);
    server.checked(result).unwrap();
    assert_eq!(
        notification(&client, "textDocument/publishDiagnostics")["version"],
        1
    );
}

#[test]
fn rejected_document_sync_warns_about_unsaved_edits() {
    let (connection, client) = Connection::memory();
    let mut server = server(&connection);
    server.sync = Some(DocumentSync::new(
        &json!({"synchronization":{"dynamicRegistration":true}}),
        true,
        false,
        None,
    ));
    let model = server.model.take().unwrap();
    server
        .loaded(Loaded::Finished(model.db, model.project, vec![]))
        .unwrap();
    let Message::Request(request) = client.receiver.try_recv().unwrap() else {
        panic!()
    };
    assert_eq!(request.method, "client/registerCapability");
    server
        .handle(Response::new_err(request.id, -32601, "Unsupported".into()).into())
        .unwrap();
    let warning = notification(&client, "window/showMessage");
    assert!(
        warning["message"]
            .as_str()
            .unwrap()
            .contains("Unsaved changes")
    );
}

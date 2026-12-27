use flate2::{Compression, write::GzEncoder};
use serde_json::Value;
use std::{
    fs,
    io::{BufRead, BufReader, Read, Write},
    net::TcpListener,
    path::Path,
    process::Command,
    thread,
    time::{Duration, Instant},
};
use tempfile::TempDir;

const PIN: &str = "9296c55fd21ec9535fdddc3b02cb47a5be4406fc";

fn project() -> TempDir {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("pdx.toml"),
        format!("[rules]\nrevision = \"{}\"\n", PIN.to_uppercase()),
    )
    .unwrap();
    dir
}

fn pdx(root: &Path) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_pdx"));
    cmd.current_dir(root)
        .env("HOME", root)
        .env("USERPROFILE", root)
        .env("PDX_RULES_DIR", root.join("store"))
        .env_remove("PDX_RULES_URL")
        .env_remove("PDX_RULES_TIMEOUT_SECS")
        .env("STELLARIS_PATH", root.join("game"));
    cmd
}

fn run(cmd: &mut Command, status: i32) -> Value {
    let output = cmd.arg("--json").output().unwrap();
    assert_eq!(output.status.code(), Some(status), "{output:?}");
    assert!(output.stderr.is_empty(), "{output:?}");
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    report["diagnostics"].clone()
}

#[test]
#[ignore = "downloads a real rule revision from GitHub"]
fn install_real_revision() {
    let dir = project();
    let result = run(pdx(dir.path()).args(["install", "rules"]), 0);
    assert_eq!(result[0]["code"], "rules-installed");
    let revision = dir.path().join("store").join(PIN);
    assert!(revision.join("config/aliases.cwt").is_file());
    assert!(revision.join("script-docs/v4.6.0/effects.log").is_file());
}

const VALID: &str = "types = { type[custom] = { path = game/common/custom } }";
const RULE: &str = "config/nested/test.cwt";
const DOC: &str = "script-docs/v4.6.0/effects.log";

fn archive(revision: &str, files: &[(&str, &str)]) -> Vec<u8> {
    let mut tar = tar::Builder::new(GzEncoder::new(Vec::new(), Compression::fast()));
    for (name, text) in files {
        let mut header = tar::Header::new_gnu();
        header.set_size(text.len() as u64);
        header.set_cksum();
        let path = format!("cwtools-stellaris-config-{revision}/{name}");
        tar.append_data(&mut header, path, text.as_bytes()).unwrap();
    }
    tar.into_inner().unwrap().finish().unwrap()
}

fn local(root: &Path, server: &TcpListener) -> Command {
    let mut cmd = pdx(root);
    let address = server.local_addr().unwrap();
    cmd.env("PDX_RULES_URL", format!("http://{address}/rules/"))
        .env("PDX_RULES_TIMEOUT_SECS", "3");
    cmd
}

fn serve(root: &Path, args: &[&str], body: Vec<u8>, status: i32) -> Value {
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    let mut cmd = local(root, &server);
    let response = respond_once(server, body);
    let result = run(cmd.args(args), status);
    response.join().unwrap();
    result
}

fn respond_once(server: TcpListener, body: Vec<u8>) -> thread::JoinHandle<()> {
    thread::spawn(move || {
        let (mut stream, _) = server.accept().unwrap();
        let request = BufReader::new(&stream)
            .lines()
            .map(Result::unwrap)
            .take_while(|s| !s.is_empty())
            .collect::<Vec<_>>();
        write!(
            stream,
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n",
            body.len()
        )
        .unwrap();
        stream.write_all(&body).unwrap();
        assert_eq!(request[0], format!("GET /rules/{PIN} HTTP/1.1"));
        for header in &request[1..] {
            let (name, _) = header.split_once(':').unwrap();
            assert!(
                matches!(
                    name.to_ascii_lowercase().as_str(),
                    "host" | "user-agent" | "accept" | "accept-encoding"
                ),
                "{header}"
            );
        }
    })
}

#[test]
fn concurrent_installs_share_one_download() {
    let dir = project();
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    let body = archive(PIN, &[(RULE, VALID), (DOC, "test")]);
    let response = respond_once(server.try_clone().unwrap(), body);
    let installers = [["install"].as_slice(), &["install", "rules"]].map(|args| {
        let mut cmd = local(dir.path(), &server);
        thread::spawn(move || run(cmd.args(args), 0))
    });
    let mut codes = installers.map(|t| t.join().unwrap()[0]["code"].as_str().unwrap().to_owned());
    response.join().unwrap();
    codes.sort();
    assert_eq!(codes, ["rules-installed", "rules-present"]);
    assert_no_connections(server);
}

fn assert_no_connections(listener: TcpListener) {
    listener.set_nonblocking(true).unwrap();
    assert_eq!(
        listener.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
}

#[test]
fn installs_missing_rules_once_and_keeps_check_and_build_offline() {
    let dir = project();
    let root = dir.path();
    let manifest = fs::read(root.join("pdx.toml")).unwrap();
    fs::create_dir(root.join("src")).unwrap();
    fs::write(root.join("src/mod.pdx"), "x: custom = {}").unwrap();
    fs::create_dir(root.join("game")).unwrap();
    fs::write(
        root.join("game/launcher-settings.json"),
        r#"{"version":"Test v4.6.2 (0abc)"}"#,
    )
    .unwrap();

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    for command in ["check", "build"] {
        let errors = run(local(root, &listener).arg(command), 2);
        assert!(
            errors[0]["message"]
                .as_str()
                .unwrap()
                .contains("pdx install rules")
        );
    }
    assert!(!root.join("store").exists());

    let body = archive(
        PIN,
        &[(RULE, VALID), (DOC, "test"), ("README.md", "ignored")],
    );
    let result = serve(root, &["install"], body, 0);
    assert_eq!(result[0]["code"], "rules-installed");
    let installed = root.join("store").join(PIN);
    assert_eq!(fs::read_to_string(installed.join(RULE)).unwrap(), VALID);
    assert_eq!(fs::read_to_string(installed.join(DOC)).unwrap(), "test");
    assert!(!installed.join("README.md").exists());

    let result = run(local(root, &listener).args(["install", "rules"]), 0);
    assert_eq!(result[0]["code"], "rules-present");
    assert_eq!(fs::read(root.join("pdx.toml")).unwrap(), manifest);
    for command in ["check", "build"] {
        run(local(root, &listener).arg(command), 0);
    }
    assert_no_connections(listener);
}

#[test]
fn unpinned_and_invalid_projects_do_not_download() {
    let dir = project();
    let root = dir.path();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    fs::write(root.join("pdx.toml"), "").unwrap();
    let output = local(root, &listener).arg("install").output().unwrap();
    assert!(output.status.success());
    assert!(
        String::from_utf8(output.stdout)
            .unwrap()
            .contains("No rule revision")
    );
    assert_eq!(
        run(local(root, &listener).arg("install"), 0)[0]["code"],
        "rules-unpinned"
    );
    assert_eq!(
        run(local(root, &listener).args(["install", "stellaris"]), 2)[0]["code"],
        "invalid-arguments"
    );
    fs::write(root.join("pdx.toml"), "[rules]\nrevision = 'bad'").unwrap();
    assert_eq!(run(local(root, &listener).arg("install"), 2)[0]["line"], 2);
    assert!(!root.join("store").exists());
    assert_no_connections(listener);
}

#[test]
fn rejected_rules_report_the_file_and_line_without_installing() {
    let dir = project();
    let body = archive(PIN, &[(RULE, "\nunknown = {}"), (DOC, "")]);
    let errors = serve(dir.path(), &["install", "rules"], body, 4);
    assert_eq!(errors[0]["code"], "invalid-rules");
    assert_eq!(
        errors[0]["path"],
        serde_json::json!(Path::new("config").join("nested").join("test.cwt"))
    );
    assert_eq!(errors[0]["line"], 2);
    assert_eq!(fs::read_dir(dir.path().join("store")).unwrap().count(), 0);
}

#[test]
fn incomplete_and_wrong_archives_leave_no_files() {
    let dir = project();
    let files = [(RULE, VALID), (DOC, "test")];
    let mut truncated = archive(PIN, &files);
    let mut tar = Vec::new();
    flate2::read::GzDecoder::new(truncated.as_slice())
        .read_to_end(&mut tar)
        .unwrap();
    let gzip = |bytes: &[u8]| {
        let mut writer = GzEncoder::new(Vec::new(), Compression::fast());
        writer.write_all(bytes).unwrap();
        writer.finish().unwrap()
    };
    let missing_end = gzip(&tar[..tar.len() - 1024]);
    *tar.last_mut().unwrap() = 1;
    truncated.pop();
    for body in [
        truncated,
        missing_end,
        gzip(&tar),
        archive("wrong", &files),
        archive(PIN, &[(RULE, VALID)]),
    ] {
        let errors = serve(dir.path(), &["install"], body, 4);
        assert_eq!(errors[0]["code"], "install-failed");
        assert_eq!(fs::read_dir(dir.path().join("store")).unwrap().count(), 0);
    }
}

#[test]
fn unresponsive_server_times_out_without_installing() {
    let dir = project();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let start = Instant::now();
    let errors = run(
        local(dir.path(), &listener)
            .env("PDX_RULES_TIMEOUT_SECS", "1")
            .arg("install"),
        4,
    );
    assert!(start.elapsed() < Duration::from_secs(10));
    assert_eq!(errors[0]["code"], "install-failed");
    assert!(
        errors[0]["message"]
            .as_str()
            .unwrap()
            .to_lowercase()
            .contains("timeout"),
        "{errors}"
    );
    assert_eq!(fs::read_dir(dir.path().join("store")).unwrap().count(), 0);
}

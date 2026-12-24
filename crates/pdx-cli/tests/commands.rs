use serde_json::{Value, json};
use std::{fs, path::Path, process::Command};
use tempfile::TempDir;

const TECHNOLOGY: &str = "tech_resonance: technology = { cost = 2000 tier = 1 }";
const GOLDEN: &[u8] = include_bytes!("../../pdx-emit/tests/fixtures/mod.txt");

fn fixture(source: impl AsRef<[u8]>) -> TempDir {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("pdx.toml"), "").unwrap();
    fs::create_dir(dir.path().join("src")).unwrap();
    fs::write(dir.path().join("src/mod.pdx"), source).unwrap();
    dir
}

fn run(cwd: &Path, args: &[&str], status: i32) -> Value {
    let output = Command::new(env!("CARGO_BIN_EXE_pdx"))
        .current_dir(cwd)
        .args(args)
        .arg("--json")
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(status), "{output:?}");
    assert!(output.stderr.is_empty(), "{output:?}");
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["compiler_version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(report["complete"], !matches!(status, 2 | 3));
    report["diagnostics"].clone()
}

#[test]
fn check_from_subdirectory_and_build_at_project_root() {
    let project = fixture(TECHNOLOGY);
    let src = project.path().join("src");
    let out = project.path().join("out");
    assert_eq!(run(&src, &["check"], 0), json!([]));
    assert!(!out.exists());
    assert_eq!(run(&src, &["build"], 0), json!([]));
    assert_eq!(
        fs::read(out.join("common/technology/mod.txt")).unwrap(),
        GOLDEN
    );
    assert!(!out.join("pdx.toml").exists());
    assert!(!src.join("out").exists());
}

#[test]
fn missing_marker_blocks_output() {
    let project = fixture(include_bytes!(
        "../../pdx-analysis/tests/fixtures/missing-registry-marker/invalid.pdx"
    ));
    for command in ["check", "build"] {
        let diagnostics = run(project.path(), &[command], 1);
        assert_eq!(diagnostics.as_array().unwrap().len(), 1);
        let d = &diagnostics[0];
        assert_eq!(d["code"], "missing-registry-marker");
        assert_eq!(d["severity"], "error");
        assert_eq!(d["path"], json!(Path::new("src").join("mod.pdx")));
        assert_eq!(d["range"], json!({"start":0,"end":14}));
        assert!(d["message"].as_str().unwrap().contains("registry marker"));
        assert!(!project.path().join("out").exists());
    }
}

#[test]
fn explicit_project_does_not_fall_back_to_parent() {
    let project = fixture(TECHNOLOGY);
    let diagnostics = run(project.path(), &["build", "--project", "src"], 2);
    assert_eq!(diagnostics[0]["code"], "invalid-project");
    assert!(!project.path().join("out").exists());
    assert!(!project.path().join("src/out").exists());
}

#[test]
fn refuses_nonempty_destination() {
    let project = fixture(TECHNOLOGY);
    let dir = project.path().join("release");
    fs::create_dir(&dir).unwrap();
    fs::write(dir.join("keep"), "original").unwrap();
    let diagnostics = run(project.path(), &["build", "--out", "release"], 4);
    assert_eq!(diagnostics[0]["code"], "output-failed");
    assert_eq!(fs::read(dir.join("keep")).unwrap(), b"original");
    assert_eq!(fs::read_dir(dir).unwrap().count(), 1);
}

#[test]
fn warnings_allow_build_into_empty_directory() {
    let project = fixture("x: technology = { nested { cost = 1 }");
    let dir = project.path().join("release");
    fs::create_dir(&dir).unwrap();
    let diagnostics = run(
        project.path(),
        &["build", "--project", ".", "--out", "release"],
        0,
    );
    assert_eq!(diagnostics[0]["severity"], "warning");
    assert!(dir.join("common/technology/mod.txt").is_file());
}

#[test]
fn invalid_arguments_and_unreadable_source_are_distinct() {
    let project = fixture([0xff]);
    assert_eq!(
        run(project.path(), &["check", "--out", "release"], 2)[0]["code"],
        "invalid-arguments"
    );
    assert_eq!(
        run(project.path(), &["build"], 3)[0]["code"],
        "analysis-failed"
    );
    assert!(!project.path().join("out").exists());
}

#[test]
fn readable_diagnostic_includes_path_range_and_suggestion() {
    let project = fixture("x: technlogy = {}");
    let output = Command::new(env!("CARGO_BIN_EXE_pdx"))
        .current_dir(project.path())
        .arg("check")
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    assert!(output.stdout.is_empty());
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(
        stderr.contains(&format!(
            "{}:1..12",
            Path::new("src").join("mod.pdx").display()
        )),
        "{stderr}"
    );
    assert!(stderr.contains("error[unknown-kind]"));
    assert!(stderr.contains("Did you mean 'technology'?"));
}

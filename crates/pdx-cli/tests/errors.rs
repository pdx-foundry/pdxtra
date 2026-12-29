#[path = "support/snapshot.rs"]
mod snapshot;
use pdx_project::CommandCode;
use serde::Deserialize;
use serde_json::Value;
use snapshot::snapshot;
use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
    process::Command,
};

#[derive(Deserialize)]
struct Case {
    args: Vec<String>,
    status: i32,
    report: Value,
}

fn cases() -> Vec<(PathBuf, Case)> {
    let mut cases = Vec::new();
    let base = Path::new("tests/fixtures/errors");
    for entry in fs::read_dir(base).unwrap() {
        let path = entry.unwrap().path();
        if !path.is_dir() {
            continue;
        }
        let paths = if path.ends_with("output-failed") {
            vec![path.join("edited"), path.join("author-file")]
        } else {
            vec![path]
        };
        for dir in paths {
            let data = fs::read(dir.join("case.json"))
                .unwrap_or_else(|e| panic!("{}: {e}", dir.display()));
            cases.push((dir, serde_json::from_slice(&data).unwrap()));
        }
    }
    cases
}

#[test]
fn every_command_error_has_a_fixture() {
    let expected: BTreeSet<_> = CommandCode::CONFIG_AND_OUTPUT
        .iter()
        .map(|c| c.as_str())
        .collect();
    let cases = cases();
    let mut found = BTreeSet::new();
    for (path, case) in &cases {
        assert!(matches!(case.status, 2 | 4));
        let errors: Vec<_> = case.report["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|d| d["severity"] == "error")
            .map(|d| d["code"].as_str().unwrap())
            .collect();
        assert_eq!(errors.len(), 1, "{}", path.display());
        assert!(
            expected.contains(errors[0]),
            "unknown fixture code {}",
            errors[0]
        );
        assert!(
            path.starts_with(Path::new("tests/fixtures/errors").join(errors[0])),
            "{}",
            path.display()
        );
        found.insert(errors[0]);
    }
    assert_eq!(
        expected,
        found,
        "missing fixtures: {:?}",
        expected.difference(&found).collect::<Vec<_>>()
    );
}

fn copy(from: &Path, to: &Path) {
    fs::create_dir_all(to).unwrap();
    for entry in fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let dest = to.join(entry.file_name());
        if entry.path().is_dir() {
            copy(&entry.path(), &dest);
        } else {
            fs::copy(entry.path(), dest).unwrap();
        }
    }
}

fn normalize(value: &mut Value, root: &Path) {
    match value {
        Value::Array(items) => items.iter_mut().for_each(|v| normalize(v, root)),
        Value::Object(fields) => fields.values_mut().for_each(|v| normalize(v, root)),
        Value::String(text) => {
            let base = root.to_str().unwrap().replace('\\', "/");
            *text = text
                .replace('\\', "/")
                .replace(&format!("{base}/project/"), "")
                .replace(&format!("{base}/"), "../");
        }
        _ => {}
    }
}

#[test]
fn error_reports_preserve_destinations() {
    for (dir, case) in cases() {
        // Watch startup needs a process with a signal handler already installed.
        // Its fixture runs in watch::tests instead.
        if dir.ends_with("watch-failed") {
            continue;
        }
        eprintln!("{}", dir.display());
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        copy(&dir, &root);
        let project = root.join("project");
        let out = project.join("out");
        let store = root.join("store");
        let mods = root.join("mods");
        let state = project.join(".pdx");
        for path in [&store, &mods] {
            fs::create_dir_all(path).unwrap();
            fs::write(path.join("author.txt"), "author").unwrap();
        }
        let run = || {
            Command::new(env!("CARGO_BIN_EXE_pdx"))
                .current_dir(&project)
                .env("STELLARIS_PATH", root.join("game"))
                .env("PDX_RULES_DIR", &store)
                .env("PDX_RULES_URL", "http://127.0.0.1:0")
                .args(&case.args)
                .output()
                .unwrap()
        };
        if dir.parent().unwrap().ends_with("output-failed") {
            let build = run();
            assert!(build.status.success(), "{build:?}");
            fs::rename(
                project.join("src/resonance.pdx"),
                project.join("src/echo.pdx"),
            )
            .unwrap();
            fs::write(project.join("src/mod.pdx"), "module = echo").unwrap();
            let file = if dir.ends_with("edited") {
                "common/technology/resonance.txt"
            } else {
                "events/echo.txt"
            };
            fs::write(out.join(file), "manual").unwrap();
        }
        fs::create_dir_all(&out).unwrap();
        fs::write(out.join("author.txt"), "author").unwrap();
        let script = root.join("partner/events/event.txt");
        #[cfg(unix)]
        if script.exists() {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&script, fs::Permissions::from_mode(0o000)).unwrap();
        }
        #[cfg(windows)]
        let _lock = script.exists().then(|| {
            use std::os::windows::fs::OpenOptionsExt;
            fs::File::options()
                .read(true)
                .share_mode(0)
                .open(&script)
                .unwrap()
        });
        // Compare the exact native error text, including localized Windows messages.
        let mut expected = case.report;
        let message = expected["diagnostics"][0]["message"].as_str().unwrap();
        if message.contains("{missing-directory}") {
            let error = fs::read_dir(store.join("missing/config")).unwrap_err();
            expected["diagnostics"][0]["message"] = message
                .replace("{missing-directory}", &error.to_string())
                .into();
        } else if message.contains("{unreadable-file}") {
            let error = match fs::read(&script) {
                Err(error) => error,
                // Privileged Unix processes can bypass mode 000.
                #[cfg(unix)]
                Ok(_) => {
                    eprintln!("Skipping unreadable-dependency: mode 000 still permits reads");
                    continue;
                }
                #[cfg(not(unix))]
                Ok(_) => panic!("expected the dependency file to be unreadable"),
            };
            expected["diagnostics"][0]["message"] = message
                .replace("{unreadable-file}", &error.to_string())
                .into();
        }
        let destinations = || [&out, &store, &mods, &state].map(|path| snapshot(path));
        let before = destinations();
        let output = run();
        assert_eq!(output.status.code(), Some(case.status), "{output:?}");
        assert!(output.stderr.is_empty(), "{output:?}");
        assert_eq!(before, destinations());
        let mut actual: Value = serde_json::from_slice(&output.stdout).unwrap();
        normalize(&mut actual, &root);
        if let Some(seconds) = actual.pointer_mut("/game/analysis_seconds") {
            assert!(seconds.as_f64().unwrap() >= 0.0);
            *seconds = 0.into();
        }
        assert_eq!(actual, expected);
    }
}

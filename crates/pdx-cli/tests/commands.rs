use serde_json::{Value, json};
use std::{fs, path::Path, process::Command};
use tempfile::TempDir;

const TECHNOLOGY: &str = "tech_resonance: technology = { area = physics tier = 1 category = { computing } cost = 2000 weight = 10 }";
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
        .env("PDX_RULES_DIR", "store")
        .env("STELLARIS_PATH", "no-game")
        .args(args)
        .arg("--reduced")
        .arg("--json")
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(status), "{output:?}");
    assert!(output.stderr.is_empty(), "{output:?}");
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["compiler_version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(report["complete"], !matches!(status, 2 | 3));
    let mut diagnostics = report["diagnostics"].clone();
    if status != 2 {
        assert_eq!(report["reduced"], true);
        assert!(report["game"].is_null());
        let warning = diagnostics.as_array_mut().unwrap().remove(0);
        assert_eq!(warning["code"], "reduced-checks");
        assert_eq!(warning["severity"], "warning");
    }
    diagnostics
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
    let project = fixture(
        "x: technology = { area = physics tier = 1 category = { computing } cost = 2000 weight = 10 potential { cost = 1 }",
    );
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
        .args(["check", "--reduced"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    assert!(output.stdout.is_empty());
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(
        stderr.contains(&format!(
            "{}:3..12",
            Path::new("src").join("mod.pdx").display()
        )),
        "{stderr}"
    );
    assert!(stderr.contains("error[unknown-kind]"));
    assert!(stderr.contains("Did you mean 'technology'?"));
}

const PIN: &str = "998b1ee43ad6e3601e5589b78045d7ef79e8f870";

fn pinned(root: &Path) -> std::path::PathBuf {
    fs::write(
        root.join("pdx.toml"),
        format!("[rules]\nrevision = \"{PIN}\"\n"),
    )
    .unwrap();
    root.join("store").join(PIN)
}

#[test]
fn pin_changes_registry_and_uses_highest_stable_version() {
    let project = fixture("x: custom = {}");
    let root = project.path();
    assert_eq!(run(root, &["check"], 1)[0]["code"], "unknown-kind");
    let dir = pinned(root);
    fs::create_dir_all(dir.join("config/nested")).unwrap();
    fs::write(
        dir.join("config/nested/test.cwt"),
        "types = { type[custom] = { path = game/common/custom } }",
    )
    .unwrap();
    let warnings = run(root, &["check"], 0);
    assert_eq!(warnings[0]["code"], "rules-version");
    for version in ["v4.9.0", "v4.10.0", "v5.0.0 beta"] {
        fs::create_dir_all(dir.join("script-docs").join(version)).unwrap();
    }
    fs::write(
        root.join("descriptor.mod"),
        "supported_version = \"4.10.*\"",
    )
    .unwrap();
    assert_eq!(run(root, &["check"], 0), json!([]));
    assert!(!root.join("out").exists());
}

#[test]
fn missing_and_rejected_pins_stop_before_output() {
    let project = fixture(TECHNOLOGY);
    let root = project.path();
    let dir = pinned(root);
    for command in ["check", "build"] {
        let errors = run(root, &[command], 2);
        assert_eq!(errors.as_array().unwrap().len(), 1);
        let d = &errors[0];
        assert_eq!(d["path"], "pdx.toml");
        assert_eq!(d["range"], json!({"start":19,"end":61}));
        assert_eq!(d["line"], 2);
        let message = d["message"].as_str().unwrap();
        assert!(message.contains(PIN) && message.contains("pdx install rules"));
        assert!(!root.join("out").exists());
        assert!(!root.join("store").exists());
    }
    fs::create_dir_all(dir.join("config")).unwrap();
    fs::write(
        dir.join("config/bad.cwt"),
        "\nunknown = {}\nother_unknown = {}",
    )
    .unwrap();
    let errors = run(root, &["build"], 2);
    assert_eq!(errors.as_array().unwrap().len(), 2);
    for (index, d) in errors.as_array().unwrap().iter().enumerate() {
        assert!(Path::new(d["path"].as_str().unwrap()).ends_with("config/bad.cwt"));
        assert_eq!(d["line"], index + 2);
        assert!(d["message"].as_str().unwrap().contains("earlier revision"));
    }
    assert!(!root.join("out").exists());
}

#[test]
fn bundled_version_ignores_patches_and_warns_without_blocking_build() {
    let project = fixture(TECHNOLOGY);
    let root = project.path();
    fs::write(root.join("pdx.toml"), "[future]\nx = 1").unwrap();
    for target in ["4.6.*", "4.6.1", "4.5.*"] {
        fs::write(
            root.join("descriptor.mod"),
            format!("\"supported_version\" = \"{target}\" # comment"),
        )
        .unwrap();
        let diagnostics = run(root, &["check"], 0);
        assert!(!root.join("out").exists());
        if target == "4.5.*" {
            assert_eq!(diagnostics.as_array().unwrap().len(), 1);
            assert_eq!(diagnostics[0]["severity"], "warning");
            assert_eq!(run(root, &["build"], 0), diagnostics);
            assert!(root.join("out/common/technology/mod.txt").exists());
        } else {
            assert_eq!(diagnostics, json!([]));
        }
    }
}

#[test]
fn invalid_rule_settings_are_configuration_errors() {
    let project = fixture(TECHNOLOGY);
    for setting in [
        "unknown = true",
        "revision = '../bad'",
        "revision = 42",
        "revision =",
    ] {
        fs::write(
            project.path().join("pdx.toml"),
            format!("[rules]\n{setting}"),
        )
        .unwrap();
        assert_eq!(
            run(project.path(), &["build"], 2)[0]["code"],
            "invalid-rules"
        );
        assert!(!project.path().join("out").exists());
    }
}

#[test]
fn unsafe_registry_paths_stop_before_output() {
    let project = fixture(TECHNOLOGY);
    let root = project.path();
    let dir = pinned(root).join("config");
    fs::create_dir_all(&dir).unwrap();
    for path in ["game/../outside", "/absolute", "game/C:/outside"] {
        fs::write(
            dir.join("paths.cwt"),
            format!("types = {{ type[technology] = {{\n path = {path} }} }}"),
        )
        .unwrap();
        for command in ["check", "build"] {
            let errors = run(root, &[command], 2);
            assert_eq!(errors[0]["line"], 2);
            assert!(
                errors[0]["message"]
                    .as_str()
                    .unwrap()
                    .contains("invalid-path"),
                "{errors}"
            );
            assert!(!root.join("out").exists());
            assert!(!root.join("outside").exists());
        }
    }
}

#[test]
fn duplicate_field_marks_both_occurrences() {
    let source = include_str!("../../pdx-analysis/tests/fixtures/duplicate-field/invalid.pdx");
    let project = fixture(source);
    let diagnostics = run(project.path(), &["check"], 1);
    let error = &diagnostics[0];
    assert_eq!(error["message"], "Field specified more than once.");
    assert_eq!(error["range"]["start"], source.rfind("tier").unwrap());
    assert_eq!(
        error["related"][0]["range"]["start"],
        source.find("tier").unwrap()
    );
}

#[test]
fn plain_and_augmented_technologies_require_fields() {
    for (path, invalid, valid) in [
        (
            Path::new("common").join("technology").join("probe.txt"),
            "tech_probe = { }",
            TECHNOLOGY.replace(": technology", ""),
        ),
        (
            Path::new("src").join("mod.pdx"),
            "tech_probe: technology = { }",
            TECHNOLOGY.to_owned(),
        ),
    ] {
        let project = tempfile::tempdir().unwrap();
        let root = project.path();
        fs::write(root.join("descriptor.mod"), "").unwrap();
        let file = root.join(&path);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(&file, invalid).unwrap();
        let errors = run(root, &["check"], 1);
        let errors = errors.as_array().unwrap();
        assert!(!errors.is_empty());
        for error in errors {
            assert_eq!(error["code"], "missing-field");
            assert_eq!(error["path"], json!(path));
        }
        fs::write(file, valid).unwrap();
        assert_eq!(run(root, &["check"], 0), json!([]));
    }
}

#[test]
fn custom_output_is_excluded_before_checking_the_destination() {
    let project = fixture(TECHNOLOGY);
    let root = project.path();
    let output = root.join("common/technology");
    fs::create_dir_all(&output).unwrap();
    fs::write(output.join("old.txt"), [0xff]).unwrap();
    let errors = run(root, &["build", "--out", "common/technology"], 4);
    assert_eq!(errors[0]["code"], "output-failed");
}

#[test]
fn excluded_files_do_not_count_as_project_inputs() {
    let project = tempfile::tempdir().unwrap();
    let root = project.path();
    fs::write(root.join("descriptor.mod"), "").unwrap();
    for dir in [
        "out/common/technology",
        "src/common/technology",
        ".cache/common/technology",
        "common/technology/.cache",
    ] {
        fs::create_dir_all(root.join(dir)).unwrap();
        fs::write(root.join(dir).join("ignored.txt"), [0xff]).unwrap();
    }
    let errors = run(root, &["check"], 1);
    assert_eq!(errors.as_array().unwrap().len(), 1);
    assert_eq!(errors[0]["code"], "missing-entry");
}

#[test]
fn mixed_project_reports_both_sources_and_emits_only_generated_files() {
    let project = fixture("tech_probe: technology = {}");
    let root = project.path();
    let dir = Path::new("common").join("technology");
    fs::create_dir_all(root.join(&dir)).unwrap();
    let plain = dir.join("plain.txt");
    fs::write(root.join(&plain), "tech_plain = {}").unwrap();
    let errors = run(root, &["check"], 1);
    let output = Command::new(env!("CARGO_BIN_EXE_pdx"))
        .current_dir(root)
        .args(["check", "--reduced"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    let stderr = String::from_utf8(output.stderr).unwrap();
    for path in [Path::new("src").join("mod.pdx"), plain.clone()] {
        assert!(
            errors
                .as_array()
                .unwrap()
                .iter()
                .any(|d| d["path"] == json!(path) && d["code"] == "missing-field")
        );
        assert!(stderr.contains(path.to_str().unwrap()));
    }
    fs::write(root.join("src/mod.pdx"), TECHNOLOGY).unwrap();
    assert_eq!(run(root, &["build"], 1)[0]["path"], json!(plain));
    fs::write(
        root.join(&plain),
        TECHNOLOGY.replace("tech_resonance: technology", "tech_plain"),
    )
    .unwrap();
    assert_eq!(run(root, &["build"], 0), json!([]));
    assert!(!root.join("out").join(plain).exists());
    assert_eq!(
        fs::read(root.join("out/common/technology/mod.txt")).unwrap(),
        GOLDEN
    );
}

#[test]
fn check_reports_scope_without_vanilla() {
    let project = fixture(include_str!(
        "../../pdx-analysis/tests/fixtures/scope-mismatch/invalid.pdx"
    ));
    let errors = run(project.path(), &["check"], 1);
    assert_eq!(errors.as_array().unwrap().len(), 1, "{errors}");
    assert_eq!(errors[0]["code"], "scope-mismatch");
    assert_eq!(
        errors[0]["message"],
        "Mismatched scope for set_country_flag. Expected country, found colony."
    );
    let note = &errors[0]["related"][0];
    assert!(note["path"].as_str().unwrap().ends_with(".cwt"));
    assert!(note["line"].as_u64().unwrap() > 0);
}

#[test]
fn check_reports_on_action_event_kind_without_vanilla() {
    let project = fixture(
        r#"
        country_event: event = { id = probe.1 hide_window = yes is_triggered_only = yes }
        planet_event: event = { id = probe.2 hide_window = yes is_triggered_only = yes }
        on_game_start_country: on_action = { events = { probe.1 probe.2 } }
    "#,
    );
    let errors = run(project.path(), &["check"], 1);
    assert_eq!(errors.as_array().unwrap().len(), 1, "{errors}");
    assert_eq!(errors[0]["code"], "scope-mismatch");
    assert_eq!(
        errors[0]["message"],
        "Mismatched event kind for probe.2. Expected country, found planet."
    );
}

#[test]
fn conflicting_parameter_uses_point_to_each_other_without_a_call_or_library() {
    let project = fixture(include_str!(
        "../../pdx-analysis/tests/fixtures/parameter-conflict/invalid.pdx"
    ));
    let errors = run(project.path(), &["check"], 1);
    assert_eq!(errors.as_array().unwrap().len(), 2);
    for i in 0..2 {
        let d = &errors[i];
        assert_eq!(d["code"], "parameter-conflict");
        assert_eq!(d["severity"], "error");
        let message = d["message"].as_str().unwrap();
        for word in ["ID", "technology", "building"] {
            assert!(message.contains(word), "{message}");
        }
        assert_eq!(d["related"][0]["range"], errors[1 - i]["range"]);
    }
}

#[test]
fn script_call_errors_show_the_argument_and_related_use() {
    let source = r#"
        probe: scripted_trigger = { is_ai = $ENABLED$ }
        country_event: event = {
            id = probe.1 hide_window = yes is_triggered_only = yes
            trigger = {
                probe = yes
                probe = { ENABLED = yes ENABELD = no }
                probe = { ENABLED = invalid }
                probe = { ENABLED = no ENABLED = yes }
                capital_scope = { probe = { ENABLED = yes } }
            }
        }
    "#;
    let project = fixture(source);
    let errors = run(project.path(), &["build"], 1);
    assert!(!project.path().join("out").exists());
    let messages: Vec<_> = errors
        .as_array()
        .unwrap()
        .iter()
        .map(|e| (e["code"].as_str().unwrap(), e["message"].as_str().unwrap()))
        .collect();
    assert_eq!(
        messages,
        [
            ("missing-argument", "Missing argument 'ENABLED' for probe."),
            (
                "unknown-argument",
                "Unknown argument 'ENABELD' for probe. Did you mean 'ENABLED'?"
            ),
            (
                "invalid-argument",
                "Argument 'ENABLED' for probe requires bool."
            ),
            (
                "duplicate-argument",
                "Argument 'ENABLED' occurs more than once in probe."
            ),
            (
                "scope-mismatch",
                "probe requires country in THIS, found colony."
            ),
        ]
    );
    assert_eq!(
        errors[3]["related"][0]["range"]["start"],
        source.find("ENABLED = no").unwrap()
    );
    assert_eq!(
        errors[4]["related"][0]["range"]["start"],
        source.find("is_ai").unwrap()
    );
}

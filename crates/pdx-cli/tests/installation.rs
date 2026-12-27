use serde_json::Value;
use std::{fs, path::Path, process::Command};
use tempfile::TempDir;

const EVENT: &str = "events/probe_events.txt";
const PROBE: &str = "country_event = { id = probe.1 hide_window = yes is_triggered_only = yes immediate = { give_technology = { tech = tech_space_sciense_1 } } }";

fn write(root: &Path, path: &str, text: &str) {
    let file = root.join(path);
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(file, text).unwrap();
}

fn fixture() -> TempDir {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    write(root, "mod/descriptor.mod", "");
    write(root, "mod/events/probe_events.txt", PROBE);
    write(
        root,
        "game/launcher-settings.json",
        r#"{"version":"Test v4.6.2 (0abc)"}"#,
    );
    // Deliberately incomplete. Only its name should reach the mod.
    write(
        root,
        "game/common/technology/test.txt",
        "tech_space_science_1 = {}",
    );
    dir
}

fn pdx(root: &Path) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_pdx"));
    cmd.current_dir(root.join("mod"))
        .env("STELLARIS_PATH", root.join("game"))
        .env("PDX_RULES_DIR", root.join("store"));
    cmd
}

fn run(root: &Path, args: &[&str], status: i32) -> Value {
    let output = pdx(root).args(args).arg("--json").output().unwrap();
    assert_eq!(output.status.code(), Some(status), "{output:?}");
    assert!(output.stderr.is_empty(), "{output:?}");
    serde_json::from_slice(&output.stdout).unwrap()
}

#[test]
fn both_commands_use_the_game_and_show_the_suggestion() {
    let dir = fixture();
    let root = dir.path();
    for command in ["check", "build"] {
        let report = run(root, &[command], 1);
        assert_eq!(report["reduced"], false);
        assert_eq!(report["game"]["version"], "4.6.2");
        assert_eq!(report["game"]["checksum"], "0abc");
        assert!(report["game"]["analysis_seconds"].is_number());
        let diagnostics = report["diagnostics"].as_array().unwrap();
        assert_eq!(diagnostics.len(), 1, "{report}");
        assert_eq!(diagnostics[0]["code"], "unknown-reference");
        assert_eq!(
            diagnostics[0]["path"],
            serde_json::json!(Path::new("events").join("probe_events.txt"))
        );
        assert!(
            diagnostics[0]["message"]
                .as_str()
                .unwrap()
                .contains("Did you mean 'tech_space_science_1'?")
        );
        assert!(!root.join("mod/out").exists());
    }
    let output = pdx(root).arg("check").output().unwrap();
    let text = String::from_utf8(output.stderr).unwrap();
    assert!(text.contains("4.6.2 (0abc)") && text.contains("analysis"));
    assert!(text.contains("tech_space_science_1"));
}

#[test]
fn missing_game_is_a_configuration_error_unless_reduced_is_explicit() {
    let dir = fixture();
    let root = dir.path();
    fs::rename(root.join("game"), root.join("elsewhere")).unwrap();
    for command in ["check", "build"] {
        let report = run(root, &[command], 2);
        assert_eq!(report["complete"], false);
        assert_eq!(report["reduced"], false);
        let message = report["diagnostics"][0]["message"].as_str().unwrap();
        assert!(message.contains("No Stellaris installation found"));
        assert!(message.contains(root.join("game").to_str().unwrap()));
        assert!(message.contains("Set STELLARIS_PATH"));
        assert!(!root.join("mod/out").exists());
    }
    for command in ["check", "build"] {
        let report = run(root, &[command, "--reduced"], 0);
        assert_eq!(report["reduced"], true);
        assert_eq!(report.get("game"), Some(&Value::Null));
        let diagnostics = report["diagnostics"].as_array().unwrap();
        assert_eq!(diagnostics.len(), 1);
        assert_eq!(diagnostics[0]["severity"], "warning");
        let message = diagnostics[0]["message"].as_str().unwrap();
        assert!(message.contains("reference checks") && message.contains("calls into vanilla"));
    }
}

#[test]
fn compares_installed_version_and_accepts_patch_differences() {
    let dir = fixture();
    let root = dir.path();
    write(
        &root.join("mod"),
        EVENT,
        &PROBE.replace("sciense", "science"),
    );
    for (target, count) in [("4.6.0", 0), ("v4.6.*", 0), ("4.5.*", 1), ("5.6.2", 1)] {
        write(
            root,
            "mod/descriptor.mod",
            &format!("supported_version = \"{target}\""),
        );
        let report = run(root, &["check"], 0);
        let diagnostics = report["diagnostics"].as_array().unwrap();
        assert_eq!(diagnostics.len(), count, "{report}");
        if count == 1 {
            assert_eq!(diagnostics[0]["severity"], "warning");
            assert!(
                diagnostics[0]["message"]
                    .as_str()
                    .unwrap()
                    .contains("4.6.2")
            );
        }
    }
    write(root, "mod/descriptor.mod", "supported_version = \"4.6.*\"");
    write(
        root,
        "game/launcher-settings.json",
        r#"{"version":"v4.7.0 (abcd)"}"#,
    );
    assert!(
        run(root, &["check"], 0)["diagnostics"][0]["message"]
            .as_str()
            .unwrap()
            .contains("4.7.0")
    );
}

#[test]
fn vanilla_calls_check_arguments() {
    let dir = fixture();
    let root = dir.path();
    write(
        root,
        "game/common/scripted_effects/test.txt",
        "grant = { give_technology = { tech = $TECH$ } }",
    );
    write(
        &root.join("mod"),
        EVENT,
        "country_event = { id = probe.1 hide_window = yes is_triggered_only = yes immediate = { grant = yes } }",
    );
    let report = run(root, &["check"], 1);
    assert_eq!(
        report["diagnostics"][0]["code"], "missing-argument",
        "{report}"
    );
}

#[test]
fn nested_inline_bodies_use_mod_locations_and_allow_overrides() {
    let dir = fixture();
    let root = dir.path();
    let event = "country_event = { id = probe.1 inline_script = outer }";
    write(&root.join("mod"), EVENT, event);
    write(
        root,
        "game/common/inline_scripts/outer.txt",
        "inline_script = nested/fields",
    );
    let fields = "game/common/inline_scripts/nested/fields.txt";
    write(root, fields, "is_triggered_only = yes");
    let missing = run(root, &["check"], 1);
    assert!(
        missing["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .any(|d| d["code"] == "missing-field")
    );
    write(root, fields, "hide_window = yes is_triggered_only = yes");
    assert_eq!(
        run(root, &["check"], 0)["diagnostics"],
        serde_json::json!([])
    );
    write(
        root,
        fields,
        "hide_window = yes is_triggered_only = yes immediate = { give_technology = { tech = tech_space_sciense_1 } }",
    );
    let report = run(root, &["check"], 1);
    let error = &report["diagnostics"][0];
    assert_eq!(error["code"], "unknown-reference", "{report}");
    assert_eq!(
        error["range"]["start"],
        event.find("inline_script").unwrap()
    );
    assert!(!report.to_string().contains("inline_scripts"));
    write(
        root,
        "mod/common/inline_scripts/nested/fields.txt",
        "hide_window = yes is_triggered_only = yes",
    );
    assert_eq!(
        run(root, &["check"], 0)["diagnostics"],
        serde_json::json!([])
    );
}

#[test]
fn forwarded_arguments_point_at_the_mod_and_build_excludes_game_files() {
    let dir = fixture();
    let root = dir.path();
    let event = "country_event = { id = probe.1 hide_window = yes is_triggered_only = yes immediate = { inline_script = { script = grant TECH = tech_space_sciense_1 } } }";
    write(&root.join("mod"), EVENT, event);
    write(
        root,
        "game/common/inline_scripts/grant.txt",
        "inline_script = { script = inner ID = $TECH$ }",
    );
    write(
        root,
        "game/common/inline_scripts/inner.txt",
        "give_technology = { tech = $ID$ }",
    );
    let report = run(root, &["build"], 1);
    let error = &report["diagnostics"][0];
    assert_eq!(error["code"], "unknown-reference", "{report}");
    assert_eq!(error["range"]["start"], event.find("tech_space").unwrap());
    write(
        &root.join("mod"),
        EVENT,
        &event.replace("sciense", "science"),
    );
    let report = run(root, &["build"], 0);
    assert_eq!(report["diagnostics"], serde_json::json!([]));
    assert_eq!(fs::read_dir(root.join("mod/out")).unwrap().count(), 0);
}

#[test]
fn full_check_reads_script_paths_from_pinned_rules() {
    let dir = fixture();
    let root = dir.path();
    let pin = "998b1ee43ad6e3601e5589b78045d7ef79e8f870";
    write(
        root,
        "mod/pdx.toml",
        &format!("[rules]\nrevision = \"{pin}\""),
    );
    write(
        root,
        &format!("store/{pin}/config/test.cwt"),
        "types = { type[custom] = { path = game/custom } }",
    );
    write(root, "mod/custom/test.txt", "}");
    let report = run(root, &["check"], 0);
    assert!(
        report["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .any(|d| d["code"] == "stray-closing-brace"),
        "{report}"
    );
}

#[test]
fn build_checks_the_body_but_emits_the_native_call() {
    let dir = fixture();
    let root = dir.path();
    fs::remove_file(root.join("mod").join(EVENT)).unwrap();
    fs::write(root.join("game/common/technology/invalid.txt"), [0xff]).unwrap();
    write(
        root,
        "mod/src/mod.pdx",
        "country_event: event = { id = probe.1 inline_script = fields hide_window = yes }",
    );
    write(
        root,
        "game/common/inline_scripts/fields.txt",
        "hide_window = yes is_triggered_only = yes",
    );
    let report = run(root, &["build"], 0);
    assert_eq!(
        report["diagnostics"][0]["code"], "duplicate-field",
        "{report}"
    );
    assert_eq!(report["diagnostics"][0]["severity"], "warning");
    let text = fs::read_to_string(root.join("mod/out/events/mod.txt")).unwrap();
    assert!(
        text.contains("inline_script = fields") && !text.contains("is_triggered_only"),
        "{text}"
    );
}

#[test]
fn build_preserves_all_calls_that_form_a_declaration() {
    let dir = fixture();
    let root = dir.path();
    fs::remove_file(root.join("mod").join(EVENT)).unwrap();
    write(
        root,
        "mod/src/mod.pdx",
        "inline_script = open inline_script = bridge inline_script = close",
    );
    write(
        root,
        "game/common/inline_scripts/open.txt",
        "country_event = { id = probe.1",
    );
    // This call ends the first event and starts the second.
    write(
        root,
        "mod/common/inline_scripts/bridge.txt",
        "hide_window = yes is_triggered_only = yes } country_event = { id = probe.2",
    );
    write(
        root,
        "game/common/inline_scripts/close.txt",
        "hide_window = yes is_triggered_only = yes }",
    );
    run(root, &["build"], 0);
    assert_eq!(
        fs::read_to_string(root.join("mod/out/events/mod.txt")).unwrap(),
        "inline_script = open\ninline_script = bridge\ninline_script = close\n"
    );
}

#[test]
fn top_level_call_emits_once_and_quoted_vanilla_text_is_a_key() {
    let dir = fixture();
    let root = dir.path();
    fs::remove_file(root.join("mod").join(EVENT)).unwrap();
    write(root, "mod/src/mod.pdx", "inline_script = events");
    let path = "game/common/inline_scripts/events.txt";
    let events = "country_event = { id = probe.1 hide_window = yes is_triggered_only = yes }
        country_event = { id = probe.2 hide_window = yes is_triggered_only = yes }";
    write(root, path, events);
    run(root, &["build"], 0);
    assert_eq!(
        fs::read_to_string(root.join("mod/out/events/mod.txt"))
            .unwrap()
            .trim(),
        "inline_script = events"
    );
    write(
        root,
        path,
        r#"country_event = { id = probe.1 title = "probe_missing_key" desc = "probe_desc" picture = GFX_evt_space is_triggered_only = yes }"#,
    );
    let report = run(root, &["check"], 1);
    assert!(
        report["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .any(|d| d["code"] == "unknown-reference"
                && d["message"].as_str().unwrap().contains("probe_missing_key")),
        "{report}"
    );
}

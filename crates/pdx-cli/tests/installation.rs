use serde_json::Value;
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};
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
        .env("HOME", root)
        .env("USERPROFILE", root)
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

fn cache_file(root: &Path) -> PathBuf {
    let mut files = fs::read_dir(root.join(".pdx/vanilla")).unwrap();
    let path = files.next().unwrap().unwrap().path();
    assert!(files.next().is_none(), "unexpected extra cache file");
    path
}

#[test]
fn a_hit_supplies_facts_and_inline_text_without_opening_game_inputs() {
    let dir = fixture();
    let root = dir.path();
    write(
        &root.join("mod"),
        EVENT,
        "country_event = { id = probe.1 inline_script = fields }",
    );
    let fields = "game/common/inline_scripts/fields.txt";
    let localization = "game/localisation/probe_l_english.yml";
    write(
        root,
        fields,
        "hide_window = yes is_triggered_only = yes immediate = { give_technology = { tech = tech_space_sciense_1 } }",
    );
    write(
        root,
        localization,
        "\u{feff}l_english:\n probe:0 \"Example\"",
    );

    let expected = run(root, &["check", "--no-cache"], 1);
    assert!(!root.join(".pdx/vanilla").exists());
    assert!(
        expected["diagnostics"][0]["message"]
            .as_str()
            .unwrap()
            .contains("tech_space_science_1")
    );
    assert_eq!(
        run(root, &["check"], 1)["diagnostics"],
        expected["diagnostics"]
    );
    let cache = cache_file(root);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(cache.metadata().unwrap().permissions().mode() & 0o077, 0);
    }
    #[cfg(windows)]
    let _locks = [fields, localization, "game/common/technology/test.txt"].map(|path| {
        use std::os::windows::fs::OpenOptionsExt;
        fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(root.join(path))
            .unwrap()
    });

    let modified = cache.metadata().unwrap().modified().unwrap();
    for command in ["check", "build"] {
        let hit = run(root, &[command], 1);
        assert_eq!(hit["diagnostics"], expected["diagnostics"]);
        assert_eq!(cache.metadata().unwrap().modified().unwrap(), modified);
        #[cfg(windows)]
        {
            let fresh = run(root, &[command, "--no-cache"], 3);
            assert_eq!(fresh["diagnostics"][0]["code"], "analysis-failed");
        }
    }
}

#[test]
fn a_local_edit_or_a_new_or_removed_input_invalidates_the_cache() {
    let dir = fixture();
    let root = dir.path();
    let script = root.join("game/common/technology/test.txt");
    let expected = run(root, &["check"], 1);
    let cache = cache_file(root);
    // Change one letter and restore the original modification time.
    let modified = script.metadata().unwrap().modified().unwrap();
    fs::write(&script, "tech_space_sciense_1 = {}").unwrap();
    fs::File::options()
        .write(true)
        .open(&script)
        .unwrap()
        .set_modified(modified)
        .unwrap();
    run(root, &["check"], 0);
    fs::remove_file(script).unwrap();
    let missing = run(root, &["check"], 1);
    assert_ne!(missing["diagnostics"], expected["diagnostics"]);
    write(
        root,
        "game/common/technology/added.txt",
        "tech_space_science_1 = {}",
    );
    assert_eq!(
        run(root, &["check"], 1)["diagnostics"],
        expected["diagnostics"]
    );
    assert_eq!(cache_file(root), cache);
}

#[test]
fn edited_rules_under_the_same_pin_do_not_reuse_old_ids() {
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
        "mod/src/mod.pdx",
        "probe: test = { needs = tech_space_science_1 }",
    );
    fs::remove_file(root.join("mod").join(EVENT)).unwrap();
    let config = format!("store/{pin}/config/test.cwt");
    let rules = "types = { type[technology] = { path = game/common/technology } type[test] = { path = game/common/test } }
        test = { needs = <technology> }";
    write(root, &config, rules);
    run(root, &["check"], 0);

    write(
        root,
        &config,
        &rules.replace("common/technology", "common/other"),
    );
    let expected = run(root, &["check", "--no-cache"], 1);
    assert!(
        expected["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .any(|d| d["code"] == "unknown-reference")
    );
    assert_eq!(
        run(root, &["check"], 1)["diagnostics"],
        expected["diagnostics"]
    );
}

#[test]
fn damaged_entries_are_replaced_unless_the_cache_is_bypassed() {
    let dir = fixture();
    let root = dir.path();
    let expected = run(root, &["check"], 1);
    let path = cache_file(root);
    let original = fs::read(&path).unwrap();
    let mut changed = original.clone();
    let middle = changed.len() / 2;
    changed[middle] ^= 1;
    for damaged in [changed, b"short".to_vec()] {
        fs::write(&path, &damaged).unwrap();
        for command in ["check", "build"] {
            let bypass = run(root, &[command, "--no-cache"], 1);
            assert_eq!(bypass["diagnostics"], expected["diagnostics"]);
            assert_eq!(fs::read(&path).unwrap(), damaged);
        }
        assert_eq!(
            run(root, &["check"], 1)["diagnostics"],
            expected["diagnostics"]
        );
        assert_eq!(fs::read(&path).unwrap(), original);
    }
}

#[test]
fn an_unavailable_cache_does_not_stop_analysis() {
    let dir = fixture();
    let root = dir.path();
    let expected = run(root, &["check", "--no-cache"], 1);
    write(root, ".pdx/vanilla", "not a directory");
    assert_eq!(
        run(root, &["check"], 1)["diagnostics"],
        expected["diagnostics"]
    );
    assert_eq!(
        fs::read_to_string(root.join(".pdx/vanilla")).unwrap(),
        "not a directory"
    );
}

#[test]
fn concurrent_commands_leave_one_reusable_file() {
    let dir = fixture();
    let root = dir.path();
    let expected = run(root, &["check", "--no-cache"], 1);
    std::thread::scope(|scope| {
        let check = scope.spawn(|| run(root, &["check"], 1));
        let build = run(root, &["build"], 1);
        assert_eq!(
            check.join().unwrap()["diagnostics"],
            expected["diagnostics"]
        );
        assert_eq!(build["diagnostics"], expected["diagnostics"]);
    });
    let path = cache_file(root);
    let modified = path.metadata().unwrap().modified().unwrap();
    assert_eq!(
        run(root, &["check"], 1)["diagnostics"],
        expected["diagnostics"]
    );
    assert_eq!(path.metadata().unwrap().modified().unwrap(), modified);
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
fn warns_when_the_installed_game_differs_from_the_supported_version() {
    let dir = fixture();
    let root = dir.path();
    write(
        &root.join("mod"),
        EVENT,
        &PROBE.replace("sciense", "science"),
    );
    write(root, "mod/descriptor.mod", "supported_version = \"4.6.*\"");
    assert_eq!(
        run(root, &["check"], 0)["diagnostics"],
        serde_json::json!([])
    );
    write(
        root,
        "game/launcher-settings.json",
        r#"{"version":"v4.7.0 (abcd)"}"#,
    );
    let report = run(root, &["check"], 0);
    let diagnostics = report["diagnostics"].as_array().unwrap();
    assert_eq!(diagnostics.len(), 1, "{report}");
    assert_eq!(diagnostics[0]["code"], "game-version");
    assert_eq!(diagnostics[0]["severity"], "warning");
    assert!(
        diagnostics[0]["message"]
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
    write(
        root,
        "mod/pdx.toml",
        "[dependencies]\npartner = { path = '../partner' }",
    );
    let report = run(root, &["check"], 2);
    assert_eq!(report["diagnostics"].as_array().unwrap().len(), 1);
    assert_eq!(report["diagnostics"][0]["code"], "missing-dependency");
    write(
        root,
        "partner/common/scripted_effects/test.txt",
        "grant = {}",
    );
    assert_eq!(
        run(root, &["check"], 0)["diagnostics"],
        serde_json::json!([])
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
    let out = root.join("mod/out");
    assert!(out.join("descriptor.mod").is_file());
    assert_eq!(
        fs::read(out.join(EVENT)).unwrap(),
        fs::read(root.join("mod").join(EVENT)).unwrap()
    );
    assert!(!out.join("common").exists());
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

#[test]
fn path_dependency_supplies_ids_and_inline_bodies_only() {
    let dir = fixture();
    let root = dir.path();
    write(
        root,
        "mod/pdx.toml",
        "[dependencies]\npartner = { path = '../partner' }",
    );
    write(
        root,
        "partner/common/technology/test.txt",
        "tech_space_sciense_1 = {}",
    );
    write(root, "partner/pdx.toml", "[dependencies]\nignored = {}");
    write(root, "partner/events/invalid.txt", "country_event = {");
    fs::write(root.join("partner/events/legacy.txt"), [0xff]).unwrap();
    let report = run(root, &["build"], 0);
    assert_eq!(report["diagnostics"], serde_json::json!([]));
    assert!(!root.join("mod/out/common").exists());
    assert!(!root.join("mod/out/events/invalid.txt").exists());

    write(
        &root.join("mod"),
        EVENT,
        "country_event = { id = probe.1 inline_script = fields }",
    );
    write(
        root,
        "partner/common/inline_scripts/fields.txt",
        "hide_window = yes is_triggered_only = yes immediate = { give_technology = { tech = tech_missing } }",
    );
    let report = run(root, &["check"], 1);
    let d = &report["diagnostics"][0];
    assert_eq!(d["code"], "unknown-reference");
    assert!(d["message"].as_str().unwrap().contains("tech_missing"));
    assert_eq!(Path::new(d["path"].as_str().unwrap()), Path::new(EVENT));
}

#[test]
fn missing_workshop_item_blocks_output_but_keeps_local_errors() {
    let dir = fixture();
    let root = dir.path();
    write(
        root,
        "mod/pdx.toml",
        "[dependencies]\npartner = { workshop = '9876543210' }",
    );
    write(root, "mod/src/mod.pdx", "broken = {}");
    write(
        root,
        "mod/localisation/test_l_english.yml",
        "\u{feff}l_english:\n key: \"one\"\n key: \"two\"",
    );
    let report = run(root, &["build"], 2);
    let ds = report["diagnostics"].as_array().unwrap();
    assert_eq!(ds.len(), 3, "{ds:?}");
    assert_eq!(ds[0]["code"], "missing-dependency");
    assert_eq!(ds[0]["path"], "pdx.toml");
    assert_eq!(ds[0]["line"], 2);
    let message = ds[0]["message"].as_str().unwrap().replace('\\', "/");
    assert!(
        message.contains("partner")
            && message.contains("steamapps/workshop/content/281990/9876543210")
    );
    assert!(ds.iter().any(|d| d["code"] == "missing-registry-marker"));
    assert!(ds.iter().any(|d| d["code"] == "conflicting-localization"));
    assert!(!root.join("mod/out").exists());
}

#[test]
fn workshop_item_in_a_second_steam_library() {
    let dir = fixture();
    let root = dir.path();
    let game = root.join("steamapps/common/Stellaris");
    fs::create_dir_all(game.parent().unwrap()).unwrap();
    fs::rename(root.join("game"), &game).unwrap();
    let library = root.join("Steam Library");
    write(
        root,
        "steamapps/libraryfolders.vdf",
        &format!(
            "\"libraryfolders\"\n{{\n\"1\"\n{{\n\"path\" \"{}\"\n}}\n}}",
            library.display().to_string().replace('\\', "\\\\")
        ),
    );
    write(
        &library,
        "steamapps/workshop/content/281990/9876543210/common/technology/test.txt",
        "tech_space_sciense_1 = {}",
    );
    write(
        root,
        "mod/pdx.toml",
        "[dependencies]\npartner = { workshop = '9876543210' }",
    );
    for dest in [
        game.join("build"),
        root.join(".pdx/build"),
        library.join("steamapps/workshop/content/281990/9876543210/build"),
    ] {
        let output = pdx(root)
            .env("STELLARIS_PATH", &game)
            .args(["build", "--out"])
            .arg(&dest)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(2), "{output:?}");
        assert!(!dest.exists());
        assert!(!root.join(".pdx").exists());
        assert!(!root.join("mod/.pdx").exists());
    }
    let output = pdx(root)
        .env("STELLARIS_PATH", game)
        .args(["check", "--json"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["diagnostics"], serde_json::json!([]));
}

#[test]
fn absolute_dependency_warns_once() {
    let dir = fixture();
    let root = dir.path();
    write(
        root,
        "partner/common/technology/test.txt",
        "tech_space_sciense_1 = {}",
    );
    write(
        root,
        "mod/pdx.toml",
        &format!(
            "[dependencies]\nx = {{ path = '{}' }}",
            root.join("partner").display()
        ),
    );
    let report = run(root, &["check"], 0);
    let ds = report["diagnostics"].as_array().unwrap();
    assert_eq!(ds.len(), 1);
    assert_eq!(ds[0]["code"], "absolute-dependency-path");
    assert_eq!(ds[0]["severity"], "warning");
}

#[test]
fn differing_effect_signatures_warn_at_each_call_in_either_order() {
    let dir = fixture();
    let root = dir.path();
    for name in ["alpha", "beta"] {
        write(
            root,
            &format!("{name}/common/scripted_effects/test.txt"),
            &format!("probe = {{ set_country_flag = ${name}$ }}"),
        );
    }
    write(
        &root.join("mod"),
        EVENT,
        "country_event = { id = probe.1 hide_window = yes is_triggered_only = yes immediate = { probe = yes probe = yes } }",
    );
    let check = |first, second| {
        write(
            root,
            "mod/pdx.toml",
            &format!(
                "[dependencies]\n{first} = {{ path = '../{first}' }}\n{second} = {{ path = '../{second}' }}"
            ),
        );
        run(root, &["check"], 0)["diagnostics"].clone()
    };
    let ds = check("alpha", "beta");
    assert_eq!(ds, check("beta", "alpha"));
    write(
        root,
        "game/common/scripted_effects/test.txt",
        "probe = {} probe = {}",
    );
    assert_eq!(ds, check("alpha", "beta"));
    assert_eq!(ds.as_array().unwrap().len(), 2, "{ds}");
    assert_ne!(ds[0]["range"], ds[1]["range"]);
    for d in ds.as_array().unwrap() {
        assert_eq!(d["code"], "conflicting-signatures");
        assert_eq!(d["severity"], "warning");
        assert!(d["message"].as_str().unwrap().contains("alpha, beta"));
    }
}

#[test]
fn missing_game_skips_dependency_analysis_with_a_warning() {
    let dir = fixture();
    let root = dir.path();
    write(
        root,
        "mod/pdx.toml",
        "[dependencies]\npartner = { path = '../missing' }",
    );
    fs::rename(root.join("game"), root.join("elsewhere")).unwrap();
    let report = run(root, &["check"], 0);
    assert_eq!(report["reduced"], true);
    let ds = report["diagnostics"].as_array().unwrap();
    assert_eq!(ds.len(), 1);
    assert_eq!(ds[0]["severity"], "warning");
    assert!(
        ds[0]["message"]
            .as_str()
            .unwrap()
            .contains("STELLARIS_PATH")
    );
}

#[test]
fn inline_expansion_requires_an_unambiguous_body() {
    let dir = fixture();
    let root = dir.path();
    write(
        &root.join("mod"),
        EVENT,
        "country_event = { id = probe.1 hide_window = yes is_triggered_only = yes immediate = { inline_script = grant } }",
    );
    write(
        root,
        "game/common/inline_scripts/grant.txt",
        "set_ship_flag = wrong_scope",
    );
    write(
        root,
        "mod/pdx.toml",
        "[dependencies]\na = { path = '../a' }\nb = { path = '../b' }",
    );
    write(root, "a/descriptor.mod", "");
    let missing = run(root, &["check"], 2);
    assert_eq!(missing["diagnostics"].as_array().unwrap().len(), 1);
    assert_eq!(missing["diagnostics"][0]["code"], "missing-dependency");
    write(
        root,
        "a/common/inline_scripts/grant.txt",
        "set_country_flag = ok",
    );
    write(
        root,
        "b/common/inline_scripts/grant.txt",
        "set_ship_flag = wrong_scope",
    );
    let conflict = run(root, &["check"], 0);
    assert_eq!(
        conflict["diagnostics"][0]["code"],
        "conflicting-inline-script"
    );
    write(
        root,
        "mod/common/inline_scripts/grant.txt",
        "set_country_flag = local",
    );
    assert_eq!(
        run(root, &["check"], 0)["diagnostics"],
        serde_json::json!([])
    );
}

#[test]
fn broken_library_sprite_stops_build_at_the_use_until_the_mod_supplies_the_texture() {
    let dir = fixture();
    let root = dir.path();
    write(&root.join("mod"), EVENT, "");
    write(
        root,
        "mod/interface/probe.gui",
        r#"guiTypes = { browserType = { name = example spriteType = "child" } }"#,
    );
    write(
        root,
        "game/pdx_online_assets/interface/online_core.gfx",
        r#"
        spriteTypes = {
            spriteType = { name = child parent = base }
            spriteType = { name = base texturefile = "gfx/base.dds" }
            spriteType = { name = unused texturefile = "gfx/unrelated.dds" }
        }
    "#,
    );
    let report = run(root, &["build"], 1);
    let errors = report["diagnostics"].as_array().unwrap();
    assert_eq!(errors.len(), 1, "{errors:?}");
    let error = &errors[0];
    assert_eq!(error["code"], "missing-texture");
    assert_eq!(
        Path::new(error["path"].as_str().unwrap()),
        Path::new("interface/probe.gui")
    );
    let message = error["message"].as_str().unwrap();
    assert!(message.contains("vanilla") && message.contains("child -> base -> gfx/base.dds"));
    write(root, "mod/gfx/base.dds", "not texture data");
    assert_eq!(
        run(root, &["check"], 0)["diagnostics"],
        serde_json::json!([])
    );
}

#[test]
fn cached_vanilla_sound_and_mesh_links_block_build_until_the_mod_supplies_both_files() {
    let dir = fixture();
    let root = dir.path();
    write(&root.join("mod"), EVENT, "");
    write(
        root,
        "mod/gfx/portraits/portraits/probe.txt",
        "portraits = { probe = { entity = ship greeting_sound = alert } }",
    );
    write(
        root,
        "game/sound/alerts/clip.asset",
        "soundeffect = { name = alert sounds = { sound = clip } } sound = { name = clip file = event/clip.wav }",
    );
    write(
        root,
        "game/gfx/models/ship.asset",
        "entity = { name = ship pdxmesh = hull }",
    );
    write(
        root,
        "game/gfx/models/ship.gfx",
        "objectTypes = { pdxmesh = { name = hull file = gfx/models/hull.mesh } }",
    );

    let report = run(root, &["check"], 1);
    let errors = report["diagnostics"].as_array().unwrap();
    assert_eq!(errors.len(), 2, "{errors:?}");
    for chain in [
        "alert -> clip -> sound/alerts/event/clip.wav",
        "ship -> hull -> gfx/models/hull.mesh",
    ] {
        assert!(errors.iter().any(|error| {
            let message = error["message"].as_str().unwrap();
            error["code"] == "missing-file"
                && message.contains("vanilla")
                && message.contains(chain)
        }));
    }
    assert_eq!(
        run(root, &["build"], 1)["diagnostics"],
        report["diagnostics"]
    );
    write(root, "mod/sound/alerts/event/clip.wav", "");
    write(root, "mod/gfx/models/hull.mesh", "");
    assert_eq!(
        run(root, &["build"], 0)["diagnostics"],
        serde_json::json!([])
    );
}

#[test]
fn project_override_changes_the_caller_without_changing_vanilla() {
    let dir = fixture();
    let root = dir.path();
    write(&root.join("mod"), EVENT, "");
    write(
        root,
        "game/common/scripted_triggers/test.txt",
        "check_ai = { is_ai = yes }",
    );
    write(
        root,
        "mod/src/mod.pdx",
        "a: army = { potential = { from = { check_ai = yes } } }",
    );
    write(
        root,
        "mod/localisation/test_l_english.yml",
        "\u{feff}l_english:\n a:0 \"Test\"\n a_plural:0 \"Tests\"\n a_desc:0 \"Description\"\n",
    );

    let expected = run(root, &["check"], 1);
    assert_eq!(expected["diagnostics"][0]["code"], "scope-mismatch");
    assert!(
        expected["diagnostics"][0]["message"]
            .as_str()
            .unwrap()
            .contains("from vanilla")
    );
    let original = fs::read(cache_file(root)).unwrap();
    write(
        root,
        "mod/pdx.toml",
        "[rules.overrides]\n\"army.potential\" = { from = \"country\" }",
    );
    for args in [&["check"][..], &["check", "--no-cache"]] {
        assert_eq!(run(root, args, 0)["diagnostics"], serde_json::json!([]));
    }
    assert_eq!(fs::read(cache_file(root)).unwrap(), original);
    write(root, "mod/pdx.toml", "");
    assert_eq!(
        run(root, &["check"], 1)["diagnostics"],
        expected["diagnostics"]
    );
}

#[cfg(unix)]
#[test]
fn linked_cache_cannot_populate_the_destination_before_refusal() {
    let dir = fixture();
    let root = dir.path();
    let out = root.join("mod/out");
    fs::create_dir(&out).unwrap();
    fs::create_dir(root.join(".pdx")).unwrap();
    std::os::unix::fs::symlink(&out, root.join(".pdx/vanilla")).unwrap();
    for dest in ["out", "../store/build"] {
        run(root, &["build", "--out", dest], 2);
        assert_eq!(fs::read_dir(&out).unwrap().count(), 0);
        assert!(!root.join("mod/.pdx").exists());
        assert!(!root.join("store").exists());
    }
}

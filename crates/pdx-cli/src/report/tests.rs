use super::Report;
use crate::Cli;
use clap::Parser;
use serde_json::{Value, json};
use std::{fs, path::Path};

// Keep a fresh project and database per command, sharing only the bundled rules.
fn run(root: &Path, command: &str, status: u8) -> Vec<Value> {
    let cli = Cli::try_parse_from(["pdx", command, "--reduced", "--json"]).unwrap();
    let mut report = Report::new(true);
    assert_eq!(
        crate::run(
            &cli.command,
            &root.canonicalize().unwrap(),
            &mut report,
            &mut crate::Engine::default()
        ),
        status
    );
    assert!(!root.join("out").exists());
    if status != 2 {
        assert!(report.reduced);
        assert!(report.game.is_none());
        let warning = report.diagnostics.remove(0);
        assert_eq!(warning["code"], "reduced-checks");
        assert_eq!(warning["severity"], "warning");
    }
    report.diagnostics
}

fn source_errors(command: &str, source: &str) -> Vec<Value> {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(root.join("pdx.toml"), "").unwrap();
    fs::create_dir(root.join("src")).unwrap();
    fs::write(root.join("src/mod.pdx"), source).unwrap();
    run(root, command, 1)
}

#[test]
fn duplicate_field_marks_both_occurrences() {
    let source = include_str!("../../../pdx-analysis/tests/fixtures/duplicate-field/invalid.pdx");
    let diagnostics = source_errors("check", source);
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
    let technology = "tech_probe: technology = { area = physics tier = 1 category = { computing } cost = 2000 weight = 10 }";
    for (path, invalid, valid) in [
        (
            Path::new("common").join("technology").join("probe.txt"),
            "tech_probe = { }",
            technology.replace(": technology", ""),
        ),
        (
            Path::new("src").join("mod.pdx"),
            "tech_probe: technology = { }",
            technology.to_owned(),
        ),
    ] {
        let project = tempfile::tempdir().unwrap();
        let root = project.path();
        fs::write(root.join("descriptor.mod"), "").unwrap();
        let file = root.join(&path);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(&file, invalid).unwrap();
        let errors = run(root, "check", 1);
        assert!(!errors.is_empty());
        for error in errors {
            assert_eq!(error["code"], "missing-field");
            assert_eq!(error["path"], json!(path));
        }
        fs::write(file, valid).unwrap();
        assert!(run(root, "check", 0).is_empty());
    }
}

#[test]
fn check_reports_scope_without_vanilla() {
    let errors = source_errors(
        "check",
        include_str!("../../../pdx-analysis/tests/fixtures/scope-mismatch/invalid.pdx"),
    );
    assert_eq!(errors.len(), 1, "{errors:?}");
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
    let errors = source_errors(
        "check",
        r#"
        country_event: event = { id = probe.1 hide_window = yes is_triggered_only = yes }
        planet_event: event = { id = probe.2 hide_window = yes is_triggered_only = yes }
        on_game_start_country: on_action = { events = { probe.1 probe.2 } }
    "#,
    );
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(errors[0]["code"], "scope-mismatch");
    assert_eq!(
        errors[0]["message"],
        "Mismatched event kind for probe.2. Expected country, found planet."
    );
}

#[test]
fn conflicting_parameter_uses_point_to_each_other_without_a_call_or_library() {
    let errors = source_errors(
        "check",
        include_str!("../../../pdx-analysis/tests/fixtures/parameter-conflict/invalid.pdx"),
    );
    assert_eq!(errors.len(), 2);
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
    let errors = source_errors("build", source);
    let messages: Vec<_> = errors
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

#[test]
fn invalid_dependency_sources_are_configuration_errors() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    for spec in [
        "path = 'a', workshop = '1'",
        "",
        "library = 'future'",
        "workshop = '../mod'",
    ] {
        fs::write(
            root.join("pdx.toml"),
            format!("[dependencies]\nx = {{ {spec} }}"),
        )
        .unwrap();
        let diagnostics = run(root, "check", 2);
        let d = &diagnostics[0];
        assert_eq!(d["code"], "invalid-dependency");
        assert_eq!(d["severity"], "error");
        if spec.contains("library") {
            assert!(d["message"].as_str().unwrap().contains("deferred"));
        }
    }
}

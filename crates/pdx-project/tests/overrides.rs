use pdx_analysis::{Code, Database, File, Project, Setter, checked_mod, definitions, diagnostics};
use pdx_project::select_rules;
use std::fs;

#[test]
fn incremental_override_edits_and_undo_match_fresh_checks() {
    let root = tempfile::tempdir().unwrap();
    let manifest = root.path().join("pdx.toml");
    let source = "a: army = { potential = { from = { is_ai = yes } } }";
    let project = |db: &Database| {
        let rules = select_rules(root.path()).ok().unwrap().rules;
        let file = File::new(db, "src/mod.pdx".into(), source.into());
        Project::new(db, "src/mod.pdx".into(), vec![file], rules)
    };
    let mut db = Database::default();
    let incremental = project(&db);
    let correction = "[rules.overrides]\n\"army.potential\" = { from = \"country\" }";
    for (text, valid) in [("", false), (correction, true), ("", false)] {
        fs::write(&manifest, text).unwrap();
        let selection = select_rules(root.path()).ok().unwrap();
        assert!(selection.warnings.is_empty());
        incremental.set_rules(&mut db).to(selection.rules);
        let fresh = Database::default();
        let baseline = project(&fresh);
        assert_eq!(diagnostics(&db, incremental), diagnostics(&fresh, baseline));
        assert_eq!(definitions(&db, incremental), definitions(&fresh, baseline));
        assert_eq!(checked_mod(&db, incremental).is_some(), valid);
        assert_eq!(checked_mod(&fresh, baseline).is_some(), valid);
        if !valid {
            assert_eq!(diagnostics(&db, incremental)[0].code, Code::ScopeMismatch);
        }
    }
}

#[test]
fn malformed_overrides_point_to_the_bad_setting() {
    let root = tempfile::tempdir().unwrap();
    for (setting, bad) in [
        ("overrides = 1", "1"),
        ("overrides.army = {}", "{}"),
        ("overrides.army = { root = true }", "true"),
        ("overrides.army = { root = 'typo' }", "'typo'"),
        ("overrides.army = { fromprev = 'planet' }", "fromprev"),
    ] {
        let text = format!("[rules]\n{setting}");
        fs::write(root.path().join("pdx.toml"), &text).unwrap();
        let errors = select_rules(root.path()).err().unwrap();
        assert_eq!(errors[0].code.as_str(), "invalid-rule-override");
        assert_eq!(&text[errors[0].range.clone()], bad);
    }
}

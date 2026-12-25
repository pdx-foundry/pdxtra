use pdx_analysis::{Code, Database, Severity, diagnostics};
use pdx_project::{discover, load};
use std::{fs, io::ErrorKind};

#[test]
fn nearest_marker_wins_and_only_entry_is_loaded() {
    let temp = tempfile::tempdir().unwrap();
    let outer = temp.path().canonicalize().unwrap();
    let root = outer.join("mod");
    let start = root.join("src/nested");
    fs::create_dir_all(&start).unwrap();
    fs::write(outer.join("pdx.toml"), "").unwrap();
    assert_eq!(discover(&start).unwrap(), outer);
    fs::write(root.join("descriptor.mod"), "").unwrap();
    assert_eq!(discover(&start).unwrap(), root);
    fs::write(root.join("src/mod.pdx"), "tech_x: = {}").unwrap();
    fs::write(start.join("ignored.pdx"), "cost =").unwrap();
    let db = Database::default();
    let project = load(&db, &start, pdx_rules::bundled()).unwrap();
    assert_eq!(project.files(&db).len(), 1);
    let errors = diagnostics(&db, project);
    assert_eq!(errors.len(), 1);
    assert_eq!(errors[0].code, Code::MissingName);
    assert_eq!(errors[0].location.path, root.join("src/mod.pdx"));
}

#[test]
fn missing_entry_is_a_configuration_error_but_bad_encoding_is_an_io_error() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    fs::write(root.join("pdx.toml"), "").unwrap();
    let db = Database::default();
    let project = load(&db, &root, pdx_rules::bundled()).unwrap();
    let errors = diagnostics(&db, project);
    assert_eq!(errors.len(), 1);
    assert_eq!(errors[0].code, Code::MissingEntry);
    assert_eq!(errors[0].severity, Severity::Error);
    assert_eq!(errors[0].location.path, root.join("src/mod.pdx"));
    fs::create_dir(root.join("src")).unwrap();
    fs::write(root.join("src/mod.pdx"), [0xff]).unwrap();
    assert_eq!(
        load(&db, &root, pdx_rules::bundled()).err().unwrap().kind(),
        ErrorKind::InvalidData
    );
}

#[test]
fn loads_nested_inline_scripts_without_registry_rules() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    fs::write(root.join("pdx.toml"), "").unwrap();
    fs::create_dir_all(root.join("common/inline_scripts/jobs")).unwrap();
    fs::write(root.join("common/inline_scripts/jobs/add.txt"), "x = yes").unwrap();
    let db = Database::default();
    let project = load(&db, &root, Default::default()).unwrap();
    assert_eq!(project.files(&db).len(), 1);
}

#[test]
fn collects_only_localization_yaml_and_reports_relative_paths() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    fs::write(root.join("descriptor.mod"), "").unwrap();
    let dir = root.join("localisation/replace/sub");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("a_l_english.yml"), "l_english:\n a:0 \"text\"").unwrap();
    fs::write(dir.join("skip.yaml"), "").unwrap();
    fs::write(root.join("skip.yml"), "").unwrap();
    let db = Database::default();
    let project = load(&db, root, pdx_rules::bundled()).unwrap();
    assert_eq!(project.files(&db).len(), 1);
    let errors = diagnostics(&db, project);
    assert_eq!(errors.len(), 1);
    assert_eq!(errors[0].code, Code::LocalizationMissingBom);
    assert_eq!(
        errors[0].location.path,
        std::path::Path::new("localisation/replace/sub/a_l_english.yml")
    );
    assert!(pdx_analysis::checked_mod(&db, project).is_none());
}

#[test]
fn multiple_languages_warn_without_blocking_builds() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    fs::write(root.join("descriptor.mod"), "").unwrap();
    fs::create_dir(root.join("localisation")).unwrap();
    fs::write(
        root.join("localisation/echo_l_french_l_english.yml"),
        "﻿l_french:\n key:0 \"Bonjour\"\nl_english:\n key:0 \"Hello\"",
    )
    .unwrap();
    let db = Database::default();
    let project = load(&db, root, pdx_rules::bundled()).unwrap();
    let warnings = diagnostics(&db, project);
    assert_eq!(warnings.len(), 1);
    assert_eq!(warnings[0].severity, Severity::Warning);
    assert_eq!(warnings[0].code, Code::LocalizationMultipleLanguages);
    assert!(warnings[0].arguments.is_empty());
    assert!(pdx_analysis::checked_mod(&db, project).is_some());
}

#[test]
fn scripted_variables_are_loaded_without_a_registry_kind() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    fs::write(root.join("pdx.toml"), "").unwrap();
    let dir = root.join("common/scripted_variables/nested");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("globals.txt"), "@half = 0.5").unwrap();
    fs::write(dir.join("ignored.md"), "@skip = yes").unwrap();
    let db = Database::default();
    let project = load(&db, root, Default::default()).unwrap();
    assert_eq!(project.files(&db).len(), 1);
    assert_eq!(pdx_analysis::definitions(&db, project).matched_files, 1);
    assert_eq!(
        pdx_analysis::facts(&db, project).scripted_variables,
        [("half".into(), Some(pdx_analysis::VariableForm::Float))].into()
    );
    assert!(diagnostics(&db, project).is_empty());
}

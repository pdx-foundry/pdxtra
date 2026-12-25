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

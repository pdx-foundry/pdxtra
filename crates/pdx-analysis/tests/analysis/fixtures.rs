use std::fs;
use std::path::Path;

use pdx_analysis::{Code, Database, File, FileInventory, Project, diagnostics, syntax_diagnostics};

fn project_files(
    db: &Database,
    root: &Path,
    dir: &Path,
    files: &mut Vec<File>,
    inventory: &mut FileInventory,
) {
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            project_files(db, root, &path, files, inventory);
        } else if path != root.join("pdx.toml") {
            let relative = path.strip_prefix(root).unwrap();
            inventory.insert(relative);
            if relative
                .extension()
                .is_some_and(|ext| ext == "dds" || ext == "wav" || ext == "mesh")
            {
                continue;
            }
            files.push(File::new(
                db,
                relative.into(),
                fs::read_to_string(path).unwrap().into(),
            ));
        }
    }
}

fn fixture_facts(db: &Database, dir: &Path) -> std::sync::Arc<pdx_analysis::Facts> {
    let mut files = Vec::new();
    let mut inventory = FileInventory::default();
    project_files(db, dir, dir, &mut files, &mut inventory);
    let provider = Project::builder("src/mod.pdx".into(), files, pdx_rules::bundled())
        .inventory(inventory)
        .new(db);
    pdx_analysis::facts(db, provider).into()
}

fn run_fixture(
    directory: &Path,
    case: &str,
) -> (std::path::PathBuf, Vec<pdx_analysis::Diagnostic>) {
    let base = directory.join(case);
    let path = if base.is_dir() {
        "src/mod.pdx".into()
    } else if base.with_extension("pdx").exists() {
        base.with_extension("pdx")
    } else {
        base.with_extension("txt")
    };
    let db = Database::default();
    let mut inventory = FileInventory::default();
    let files = if base.is_dir() {
        let mut files = vec![];
        project_files(&db, &base, &base, &mut files, &mut inventory);
        files
    } else if path.exists() {
        vec![File::new(
            &db,
            path.clone(),
            fs::read_to_string(&path).unwrap().into(),
        )]
    } else {
        vec![]
    };
    let library = directory.join("library");
    let vanilla = library.is_dir().then(|| fixture_facts(&db, &library));
    let mut dependencies = vec![];
    for name in ["alpha", "beta"] {
        let dir = directory.join(name);
        if dir.is_dir() {
            dependencies.push((name.into(), fixture_facts(&db, &dir)));
        }
    }
    let project = Project::builder(path.clone(), files, pdx_rules::bundled())
        .inventory(inventory)
        .conflicting_scripts(if directory.ends_with("conflicting-inline-script") {
            ["fields".to_string()].into()
        } else {
            Default::default()
        })
        .dependencies(dependencies)
        .vanilla(vanilla)
        .complete(
            directory.ends_with("conflicting-localization")
                || base.join("interface").is_dir()
                || base.join("sound").is_dir(),
        )
        .new(&db);
    let expected_path = match project.files(&db).as_slice() {
        [file]
            if pdx_localization::is_localization(file.path(&db))
                || pdx_analysis::is_asset_path(file.path(&db)) =>
        {
            file.path(&db).clone()
        }
        _ => path,
    };
    (expected_path, diagnostics(&db, project).clone())
}

#[test]
fn diagnostic_pairs() {
    let root = Path::new("tests/fixtures");
    let mut directories = Vec::new();
    for entry in fs::read_dir(root).unwrap() {
        let entry = entry.unwrap();
        if entry.file_type().unwrap().is_dir() {
            directories.push(entry.file_name().into_string().unwrap());
        }
    }

    let mut codes: Vec<_> = Code::ALL.iter().map(|code| code.as_str()).collect();
    codes.sort_unstable();
    directories.sort_unstable();
    assert_eq!(
        directories, codes,
        "fixture directories must match registered codes"
    );

    for code in codes {
        let directory = root.join(code);
        let (invalid, diagnostics) = run_fixture(&directory, "invalid");
        assert!(
            diagnostics.iter().any(|d| d.code.as_str() == code),
            "{code}: {diagnostics:?}"
        );

        let mut actual = Vec::new();
        for diagnostic in diagnostics {
            let path = if diagnostic.location.path == invalid {
                String::new()
            } else {
                format!(
                    "{} ",
                    diagnostic
                        .location
                        .path
                        .to_string_lossy()
                        .replace('\\', "/")
                )
            };
            actual.push(format!(
                "{path}{} {:?}",
                diagnostic.code.as_str(),
                diagnostic.location.range
            ));
        }

        let expected = fs::read_to_string(directory.join("expected.txt")).unwrap();
        assert_eq!(actual, expected.lines().collect::<Vec<_>>(), "{code}");

        let (_, diagnostics) = run_fixture(&directory, "valid");
        assert!(
            diagnostics.is_empty(),
            "{code} valid input: {diagnostics:?}"
        );
    }
}

#[test]
fn parser_messages_and_repaired_text_stay_out_of_arguments() {
    use pdx_analysis::Severity;
    let path = Path::new("common/probe.txt");
    let errors = syntax_diagnostics(path, "cost =");
    assert_eq!(errors[0].severity, Severity::Error);
    assert!(errors[0].arguments.is_empty());

    let repairs = syntax_diagnostics(path, "probe { } }");
    assert_eq!(repairs.len(), 2);
    assert_eq!(repairs[0].code, Code::OperatorLessEntry);
    assert_eq!(repairs[1].code, Code::StrayClosingBrace);
    for repair in repairs {
        assert_eq!(repair.severity, Severity::Warning);
        assert!(repair.arguments.is_empty());
    }
}

#[test]
fn plain_project_matches_game_paths_and_preserves_nested_origins() {
    let db = Database::default();
    let root = Path::new("tests/projects/plain");
    let mut files = vec![];
    project_files(&db, root, root, &mut files, &mut FileInventory::default());
    let project = Project::new(&db, "src/mod.pdx".into(), files, pdx_rules::bundled());
    assert!(
        diagnostics(&db, project).is_empty(),
        "{:?}",
        diagnostics(&db, project)
    );
    let result = pdx_analysis::definitions(&db, project);
    assert_eq!(result.matched_files, 6);
    assert!(result.output.is_empty());
    let expected = [
        ("technology", "tech_probe"),
        ("alert", "low_power"),
        ("alert_icon", "warning"),
        ("diplomacy_economy", "test"),
        ("solar_system_initializer", "star"),
        ("solar_system_initializer_random_list", "planets"),
        ("event", "probe.1"),
        ("text_color", "red"),
    ];
    assert_eq!(
        result.items.len(),
        expected.len(),
        "{:?}",
        result.index.keys()
    );
    for (kind, id) in expected {
        assert_eq!(result.index[kind][id].len(), 1);
    }
    let source = &result.index["alert"]["low_power"][0].origin.source;
    assert_eq!(source.path, Path::new("common/alerts.txt"));
    assert_eq!(
        &fs::read_to_string(root.join(&source.path)).unwrap()[source.range.clone()],
        "low_power = {}"
    );
}

use pdx_analysis::{
    Argument, Code, Database, File, FileInventory, Project, Setter, Severity, diagnostics, facts,
};
use pdx_rules::Rules;

fn inventory(path: &str) -> FileInventory {
    let mut files = FileInventory::default();
    files.insert(path.as_ref());
    files
}

#[test]
fn file_forms_check_literal_values_only_in_complete_projects() {
    for (form, value, path) in [
        ("filepath", "gfx/p.dds", "gfx/p.dds"),
        ("filepath[gfx/job_,.dds]", "p", "gfx/job_p.dds"),
        (
            "filepath[common/inline_scripts/,.txt]",
            "probe",
            "common/inline_scripts/probe.txt",
        ),
        ("filename[gfx]", "p.dds", "gfx/p.dds"),
        ("icon[gfx]", "p", "gfx/p.dds"),
    ] {
        let mut db = Database::default();
        let config = format!(
            "types = {{ type[test] = {{ path = game/common/test }} }}\ntest = {{ x = {form} }}"
        );
        let rules = Rules::load(&[("test.cwt", &config)]).unwrap();
        let source = format!(r#"probe: test = {{ x = "{value}" }}"#);
        let file = File::new(&db, "mod.pdx".into(), source.clone().into());
        let p = Project::new(&db, "mod.pdx".into(), vec![file], rules.into());
        assert!(diagnostics(&db, p).is_empty());
        p.set_complete(&mut db).to(true);
        let [error] = diagnostics(&db, p).as_slice() else {
            panic!("{form}: {:?}", diagnostics(&db, p))
        };
        assert_eq!(error.code, Code::MissingFile);
        assert_eq!(error.severity, Severity::Error);
        assert_eq!(error.arguments, [Argument::Id(path.into())]);
        assert_eq!(&source[error.location.range.clone()], value);
        p.set_inventory(&mut db)
            .to(inventory(&path.to_uppercase().replace('/', "\\")));
        assert!(diagnostics(&db, p).is_empty());
    }
}

#[test]
fn technology_icon_can_come_from_vanilla_or_a_dependency() {
    let mut db = Database::default();
    let path = "gfx/interface/icons/technologies/tech_probe_icon.dds";
    let file = File::new(
        &db,
        "common/technology/mod.txt".into(),
        "tech_probe = { icon = tech_probe_icon }".into(),
    );
    let base = Project::builder("src/mod.pdx".into(), vec![], pdx_rules::bundled())
        .inventory(inventory(path))
        .new(&db);
    let library = std::sync::Arc::new(facts(&db, base));
    let p = Project::builder("src/mod.pdx".into(), vec![file], pdx_rules::bundled())
        .complete(true)
        .new(&db);
    let missing = |db: &Database| {
        diagnostics(db, p)
            .iter()
            .any(|d| d.code == Code::MissingFile && d.arguments == [Argument::Id(path.into())])
    };
    assert!(missing(&db));
    p.set_vanilla(&mut db).to(Some(library.clone()));
    assert!(!missing(&db));
    p.set_vanilla(&mut db).to(None);
    p.set_dependencies(&mut db)
        .to(vec![("alpha".into(), library)]);
    assert!(!missing(&db));
    let start = file.text(&db).find("tech_probe_icon").unwrap();
    let preview = pdx_analysis::image_preview(&db, p, file, start).unwrap();
    assert_eq!(preview.path, std::path::Path::new(path));
    assert_eq!(&file.text(&db)[preview.range], "tech_probe_icon");
}

#[test]
fn inline_calls_report_the_script_value_once() {
    let db = Database::default();
    let source = r#"inline_script = top tech_probe = { inline_script = { script = "nested" } inline_script = $PARAM$ icon = @variable }"#;
    let file = File::new(&db, "common/technology/mod.txt".into(), source.into());
    let p = Project::builder("src/mod.pdx".into(), vec![file], pdx_rules::bundled())
        .complete(true)
        .new(&db);
    let errors: Vec<_> = diagnostics(&db, p)
        .iter()
        .filter(|d| d.code == Code::MissingFile)
        .collect();
    assert_eq!(errors.len(), 2, "{errors:?}");
    for (error, name) in errors.iter().zip(["top", "nested"]) {
        assert_eq!(&source[error.location.range.clone()], name);
        assert_eq!(
            error.arguments,
            [Argument::Id(format!("common/inline_scripts/{name}.txt"))]
        );
    }
}

#[test]
fn alternatives_take_precedence_over_file_checks() {
    let db = Database::default();
    let rules: std::sync::Arc<Rules> = Rules::load(&[(
        "test.cwt",
        "types = { type[test] = { path = game/common/test } type[other] = { path = game/common/other } }
        test = { x = icon[gfx] x = <other> y = filepath y = scalar }
        other = {}",
    )])
    .unwrap()
    .into();
    for (value, missing) in [("known", false), ("absent", true), ("$PARAM$", false)] {
        let source = format!("known: other = {{}} probe: test = {{ x = {value} y = arbitrary }}");
        let file = File::new(&db, "mod.pdx".into(), source.into());
        let p = Project::builder("mod.pdx".into(), vec![file], rules.clone())
            .complete(true)
            .new(&db);
        let errors = diagnostics(&db, p);
        assert_eq!(errors.len(), usize::from(missing), "{errors:?}");
        if missing {
            assert_eq!(errors[0].code, Code::MissingFile);
            assert_eq!(errors[0].arguments, [Argument::Id("gfx/absent.dds".into())]);
        }
    }
}

#[test]
fn scoped_effects_keep_file_errors_but_allow_clearing_a_room() {
    let db = Database::default();
    let file = File::new(&db,"common/scripted_effects/test.txt".into(),
        r#"probe = { room_name_override = outside root = { room_name_override = inside room_name_override = "" } }"#.into());
    let p = Project::builder("mod.pdx".into(), vec![file], pdx_rules::bundled())
        .complete(true)
        .new(&db);
    let paths: Vec<_> = diagnostics(&db, p)
        .iter()
        .filter(|d| d.code == Code::MissingFile)
        .map(|d| &d.arguments[0])
        .collect();
    assert_eq!(
        paths,
        [
            &Argument::Id("gfx/portraits/city_sets/outside.dds".into()),
            &Argument::Id("gfx/portraits/city_sets/inside.dds".into())
        ]
    );
}

#[test]
fn relative_audio_uses_the_generated_directory() {
    let db = Database::default();
    let file = File::new(
        &db,
        "src/mod.pdx".into(),
        "track: music = { file = track.ogg }".into(),
    );
    let p = Project::builder("src/mod.pdx".into(), vec![file], pdx_rules::bundled()).complete(true);
    let project = p.new(&db);
    assert!(
        diagnostics(&db, project)
            .iter()
            .any(|d| d.code == Code::MissingFile
                && d.arguments == [Argument::Id("music/track.ogg".into())])
    );
}

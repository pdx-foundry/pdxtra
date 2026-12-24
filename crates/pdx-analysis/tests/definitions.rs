use pdx_analysis::{Argument, Code, Database, File, Project, Setter, definitions, diagnostics};
use std::path::Path;

fn project(db: &Database, source: &str) -> Project {
    let path = Path::new("src/mod.pdx");
    let file = File::new(db, path.into(), source.into());
    Project::new(db, path.into(), vec![file], pdx_rules::bundled())
}

#[test]
fn planned_technology_keeps_its_source_and_body() {
    let db = Database::default();
    let source = "# λ\ntech_x: technology = { cost = 2000 }\n";
    let project = project(&db, source);
    let result = definitions(&db, project);
    assert_eq!(result.output.len(), 1);
    let items = &result.output[Path::new("common/technology/mod.txt")];
    assert_eq!(items.len(), 1);
    assert_eq!(items, &result.index["technology"]["tech_x"]);
    let item = &items[0];
    assert_eq!(&item.origin.source.path, project.entry(&db));
    assert!(item.origin.expansion.is_empty());
    let text = &source[item.origin.source.range.clone()];
    assert_eq!(text, "tech_x: technology = { cost = 2000 }");
    assert_eq!(item.syntax().text(), text);
    assert!(diagnostics(&db, project).is_empty());
}

#[test]
fn incomplete_definitions_keep_their_place_after_an_edit() {
    let mut db = Database::default();
    let project = project(&db, "old: technology = {}");
    assert!(definitions(&db, project).index["technology"].contains_key("old"));
    project.files(&db)[0]
        .set_text(&mut db)
        .to("z: technology = {}\na: technology = { cost = }".into());
    let result = definitions(&db, project);
    let tech = &result.index["technology"];
    assert_eq!(tech.len(), 2);
    assert_eq!(
        result.output[Path::new("common/technology/mod.txt")],
        [tech["z"][0].clone(), tech["a"][0].clone()]
    );
    assert_eq!(diagnostics(&db, project)[0].code, Code::MissingValue);
}

#[test]
fn only_known_markers_produce_definitions() {
    let db = Database::default();
    let project = project(&db, "x = {}\ny: tecnology = {}\nz: technology = {}");
    let errors = diagnostics(&db, project);
    assert_eq!(errors.len(), 2);
    assert_eq!(errors[0].code, Code::MissingRegistryMarker);
    assert_eq!(errors[1].code, Code::UnknownKind);
    assert_eq!(
        errors[1].arguments,
        [Argument::SuggestedKind("technology".into())]
    );
    let result = definitions(&db, project);
    assert_eq!(result.items.len(), 3);
    assert_eq!(result.index.len(), 1);
    assert_eq!(
        result.output[Path::new("common/technology/mod.txt")],
        result.items[2..]
    );
}

#[test]
fn anonymous_top_level_block_has_no_marker() {
    let db = Database::default();
    let project = project(&db, "{ cost = 1 }");
    let errors = diagnostics(&db, project);
    assert_eq!(errors.len(), 1);
    assert_eq!(errors[0].code, Code::MissingRegistryMarker);
    assert_eq!(errors[0].location.range, 0..12);
}

#[test]
fn one_blocking_error_withholds_the_whole_plan() {
    let db = Database::default();
    for (source, code) in [
        ("bad = {}", Code::MissingRegistryMarker),
        ("bad: technology = { cost = }", Code::MissingValue),
        ("bad: unknown = {}", Code::UnknownKind),
    ] {
        let project = project(&db, &format!("good: technology = {{}}\n{source}"));
        assert_eq!(diagnostics(&db, project)[0].code, code);
        assert!(pdx_analysis::checked_mod(&db, project).is_none());
    }
}

#[test]
fn native_keys_require_one_registry() {
    let db = Database::default();
    let events = project(&db, "country_event = { id = probe.1 }");
    assert!(diagnostics(&db, events).is_empty());
    let result = definitions(&db, events);
    assert_eq!(
        result.index["event"]["probe.1"],
        result.output[Path::new("events/mod.txt")]
    );
    for key in ["random_list", "swap_type", "tradition_swap"] {
        let ambiguous = project(&db, &format!("{key} = {{}}"));
        assert_eq!(
            diagnostics(&db, ambiguous)[0].code,
            Code::MissingRegistryMarker
        );
    }
}

#[test]
fn prefix_and_base_type_restrict_plain_matches() {
    let db = Database::default();
    let mut rules = pdx_rules::Rules::default();
    for (name, base_type) in [("technology", None), ("swap", Some("technology".into()))] {
        rules.kinds.insert(
            name.into(),
            pdx_rules::RegistryKind {
                name: name.into(),
                paths: vec!["common/technology".into()],
                starts_with: Some("tech_".into()),
                base_type,
                ..Default::default()
            },
        );
    }
    let file = File::new(
        &db,
        "common/technology/test.txt".into(),
        "tech_x = {} other = {}".into(),
    );
    let project = Project::new(&db, "src/mod.pdx".into(), vec![file], rules.into());
    let result = definitions(&db, project);
    assert_eq!(result.items.len(), 1);
    assert!(result.index["technology"].contains_key("tech_x"));
}

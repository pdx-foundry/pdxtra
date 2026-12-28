use pdx_analysis::{
    Argument::*, Code, Database, File, Project, Setter, Severity, diagnostics, facts,
    missing_localization_counts,
};
use pdx_rules::Rules;

fn french(db: &Database, file: &str, entries: &str) -> File {
    File::new(
        db,
        format!("localisation/{file}_l_french.yml").into(),
        format!("﻿l_french:\n{entries}\n").into(),
    )
}

#[test]
fn event_titles_track_usable_keys_across_edits() {
    let mut db = Database::default();
    let path = "events/probe_events.txt";
    let script = File::new(
        &db,
        path.into(),
        "country_event = { id = probe.1 title = probe.1.name }".into(),
    );
    let file = french(
        &db,
        "test",
        " probe.1.names: \"Near\"\n probe.1.name: \"unfinished",
    );
    let project = Project::new(&db, path.into(), vec![script, file], pdx_rules::bundled());
    let missing = |db: &Database| {
        diagnostics(db, project)
            .iter()
            .filter(|d| d.code == Code::UnknownReference)
            .cloned()
            .collect::<Vec<_>>()
    };
    assert!(missing(&db).is_empty());
    project.set_complete(&mut db).to(true);
    for value in ["probe.1.name", "\"probe.1.name\""] {
        let source = format!("country_event = {{ id = probe.1 title = {value} }}");
        script.set_text(&mut db).to(source.clone().into());
        let errors = missing(&db);
        assert_eq!(errors.len(), 1, "{errors:?}");
        let error = &errors[0];
        assert_eq!(error.severity, Severity::Error);
        assert_eq!(&source[error.location.range.clone()], "probe.1.name");
        assert_eq!(
            error.arguments,
            [
                Id("probe.1.name".into()),
                ExpectedKind("localization_key".into()),
                SuggestedId("probe.1.names".into())
            ]
        );
    }
    file.set_text(&mut db)
        .to("﻿l_french:\n probe.1.name: \"$DYNAMIC$\"".into());
    assert!(missing(&db).is_empty());
}

#[test]
fn suggestions_rank_all_usable_keys_and_follow_library_changes() {
    let mut db = Database::default();
    let keys = french(&db, "local", " probe_b: \"B\"");
    let script = File::new(
        &db,
        "events/test.txt".into(),
        "country_event = { id = probe.1 title = probe_x }".into(),
    );
    let p = Project::builder("mod.pdx".into(), vec![keys, script], pdx_rules::bundled())
        .complete(true)
        .new(&db);
    for (entries, expected) in [
        (" probe_a: \"A\"", "probe_a"),
        (" probe_ab: \"AB\"", "probe_b"),
        (" probe_: \"Short\"", "probe_"),
        (" probe_a: \"unfinished", "probe_b"),
    ] {
        let file = french(&db, "library", entries);
        let library = Project::new(&db, "mod.pdx".into(), vec![file], pdx_rules::bundled());
        let vanilla = facts(&db, library);
        p.set_vanilla(&mut db).to(Some(vanilla.into()));
        let errors = diagnostics(&db, p);
        assert!(
            errors.iter().any(|error| error.arguments
                == [
                    Id("probe_x".into()),
                    ExpectedKind("localization_key".into()),
                    SuggestedId(expected.into()),
                ]),
            "{errors:?}"
        );
    }
}

#[test]
fn subtype_templates_apply_each_option_even_without_a_body_rule() {
    let db = Database::default();
    let rules = Rules::load(&[(
        "test.cwt",
        r#"
    types = {
        type[technology] = {
            path = "game/common/technology"
            subtype[rare] = { rare = yes }
            localisation = {
                ## required
                name = "$"
                ## optional
                tooltip = "$_tooltip"
                subtype[rare] = { desc = "$_desc" }
                subtype[!rare] = { other = "$_other" }
            }
        }
    }"#,
    )])
    .unwrap();
    let path = "common/technology/test.txt";
    let file = File::new(&db, path.into(), "tech_probe = { rare = yes }".into());
    let p = Project::builder(path.into(), vec![file], rules.into())
        .complete(true)
        .new(&db);
    let errors = diagnostics(&db, p);
    assert_eq!(errors.len(), 2, "{errors:?}");
    for (error, (key, level)) in errors.iter().zip([
        ("tech_probe", Severity::Error),
        ("tech_probe_desc", Severity::Warning),
    ]) {
        assert_eq!(error.location.range, 0..10);
        assert_eq!(error.severity, level);
        assert_eq!(error.arguments[0], Id(key.into()));
    }
    assert_eq!(missing_localization_counts(&db, p)["technology"], [1, 1, 1]);
}

#[test]
fn complete_entries_beat_incomplete_library_entries() {
    let db = Database::default();
    let rules = Rules::load(&[(
        "test.cwt",
        r#"
    types = { type[example] = { path = "game/common/example" } }
    example = { a = localisation b = localisation_synced c = localisation_inline }
    "#,
    )])
    .unwrap();
    let library = |entries| {
        let file = french(&db, "library", entries);
        let p = Project::new(&db, "mod.pdx".into(), vec![file], pdx_rules::bundled());
        std::sync::Arc::new(facts(&db, p))
    };
    let vanilla = library(" first: \"private\"\n shared: \"unfinished");
    assert!(!format!("{vanilla:?}").contains("private"));
    let dep = library(" shared: \"ok\"\n broken: \"unfinished");
    let path = "common/example/test.txt";
    let source = "test = { a = first b = shared c = \"broken\" }";
    let file = File::new(&db, path.into(), source.into());
    let p = Project::builder(path.into(), vec![file], rules.into())
        .vanilla(Some(vanilla))
        .dependencies(vec![("dep".into(), dep)])
        .new(&db);
    let errors = diagnostics(&db, p);
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(errors[0].code, Code::IncompleteLocalization);
    assert_eq!(errors[0].severity, Severity::Warning);
    assert_eq!(&source[errors[0].location.range.clone()], "broken");
}

#[test]
fn conflicts_compare_exact_text_within_language_and_layer() {
    let mut db = Database::default();
    let a = french(&db, "a", " key: \"private\"");
    let b = french(&db, "b", " key:1 \"private\"");
    let replacement = french(&db, "replace/c", " key: \"other\"");
    let english = File::new(
        &db,
        "localisation/test_l_english.yml".into(),
        "﻿l_english:\n key: \"different\"".into(),
    );
    let p = Project::builder(
        "mod.pdx".into(),
        vec![a, b, replacement, english],
        pdx_rules::bundled(),
    )
    .complete(true)
    .new(&db);
    assert!(diagnostics(&db, p).is_empty());
    b.set_text(&mut db)
        .to("﻿l_french:\n key: \"changed\"".into());
    let errors = diagnostics(&db, p);
    assert_eq!(errors.len(), 1);
    assert_eq!(errors[0].code, Code::LocalizationConflict);
    assert_eq!(&errors[0].location.path, b.path(&db));
    assert_eq!(&errors[0].related[0].path, a.path(&db));
    assert_eq!(errors[0].arguments, [Id("key".into())]);
}

#[test]
fn mutations_only_edit_independent_key_fields() {
    let db = Database::default();
    let rules = Rules::load(&[(
        "test.cwt",
        r#"
        scopes = { design = {} }
        types = {
            type[component_set] = {
                path = "game/common/component_sets"
                name_field = key
                localisation = { name = "$" }
            }
        }
        component_set = {
            key = localisation
            design = localisation
            design = <component_set>
            design = scope[design]
            fallback = localisation
            fallback = scalar
            title = localisation
        }
    "#,
    )])
    .unwrap();
    let path = "common/component_sets/test.txt";
    let file = File::new(
        &db,
        path.into(),
        "component_set = { key = probe design = probe fallback = probe title = independent }"
            .into(),
    );
    let keys = french(&db, "test", " probe: \"A\"\n independent: \"B\"");
    let p = Project::builder(path.into(), vec![file, keys], rules.into())
        .complete(true)
        .new(&db);
    assert!(diagnostics(&db, p).is_empty());
    let sites = pdx_analysis::mutation_sites(&db, p);
    let found: Vec<_> = sites
        .iter()
        .map(|s| (s.family.clone(), s.id.as_str()))
        .collect();
    // The key names the definition and the fallback accepts any text.
    // The design is not a scope, so its edit must give a diagnostic.
    assert_eq!(
        found,
        [
            (pdx_analysis::ReferenceFamily::Localization, "probe"),
            (pdx_analysis::ReferenceFamily::Localization, "independent"),
        ]
    );
}

#[test]
fn a_selector_uses_the_subtype_of_the_definition_it_names() {
    let mut db = Database::default();
    let source = "sizes: ship_size = {}
        open: ship_size = { is_designable = yes }
        closed: ship_size = { is_designable = no }
        a: section_template = { key = \"NAME_OPEN\" ship_size = open }
        b: section_template = { key = \"NAME_CLOSED\" ship_size = closed }
        c: section_template = { key = \"NAME_DEFAULT\" ship_size = sizes }
        d: section_template = { key = \"NAME_MISSING\" ship_size = absent }
        e: section_template = { key = \"NAME_PARAMETER\" ship_size = $SIZE$ }";
    let script = File::new(&db, "src/mod.pdx".into(), source.into());
    let loc = french(&db, "test", " other: \"x\"");
    let project = Project::new(
        &db,
        "src/mod.pdx".into(),
        vec![script, loc],
        pdx_rules::bundled(),
    );
    project.set_complete(&mut db).to(true);
    let missing: Vec<_> = diagnostics(&db, project)
        .iter()
        .filter(|d| {
            d.arguments
                .contains(&ExpectedKind("localization_key".into()))
        })
        .filter_map(|d| match &d.arguments[0] {
            Id(id) if id.starts_with("NAME_") => Some(id.clone()),
            _ => None,
        })
        .collect();
    // An unknown size has its own report and does not also need a name.
    assert_eq!(missing, ["NAME_DEFAULT", "NAME_OPEN"]);
}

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
        NAME_OPEN: section_template = { ship_size = open }
        NAME_CLOSED: section_template = { ship_size = closed }
        NAME_DEFAULT: section_template = { ship_size = sizes }
        NAME_MISSING: section_template = { ship_size = absent }
        NAME_PARAMETER: section_template = { ship_size = $SIZE$ }";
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

#[test]
fn inline_keys_resolve_across_files_and_check_only_identifiable_substitutions() {
    let mut db = Database::default();
    let source = r#"country_event = {
        id = probe.1
        title = "Private §G[Root.GetName]§! $VALUE$ $1$ $shared$ $probe.1.a$ $probe.missing|Y$"
        desc = resonance.missing
        picture = GFX_evt_space
        option = { name = "Next" }
    }"#;
    let script = File::new(&db, "src/mod.pdx".into(), source.into());
    let legacy = File::new(&db, "events/legacy.txt".into(),
        r#"country_event = { id = probe.2 title = "probe.1.name" desc = "missing_plain" picture = GFX_evt_space }"#.into());
    let file = french(&db, "test", " shared:0 \"Shared\"");
    let project = Project::builder(
        "src/mod.pdx".into(),
        vec![legacy, script, file],
        pdx_rules::bundled(),
    )
    .complete(true)
    .new(&db);
    let missing = |db: &Database| {
        let errors = diagnostics(db, project);
        assert!(!format!("{errors:?}").contains("Private"));
        errors
            .iter()
            .filter(|d| {
                d.code == Code::UnknownReference
                    && d.arguments
                        .contains(&ExpectedKind("localization_key".into()))
            })
            .map(|d| {
                let file = if &d.location.path == script.path(db) {
                    script
                } else {
                    legacy
                };
                file.text(db)[d.location.range.clone()].to_owned()
            })
            .collect::<std::collections::BTreeSet<_>>()
    };
    assert_eq!(
        missing(&db),
        ["probe.missing", "resonance.missing", "missing_plain"]
            .map(String::from)
            .into()
    );
    let exported = facts(&db, project);
    assert!(exported.localization.usable.contains_key("probe.1.name"));
    assert!(!format!("{exported:?}").contains("Private"));
    script.set_text(&mut db).to(source
        .replace("probe.missing", "shared")
        .replace("resonance.missing", "probe.1.name")
        .into());
    assert_eq!(missing(&db), ["missing_plain".to_owned()].into());
}

#[test]
fn hand_written_english_wins_or_conflicts_at_both_sources() {
    let mut db = Database::default();
    let source = r#"notify: scripted_effect = { custom_tooltip = "Private" }"#;
    let script = File::new(&db, "src/mod.pdx".into(), source.into());
    let file = File::new(
        &db,
        "localisation/test_l_english.yml".into(),
        "﻿l_english:\n notify.custom_tooltip:3 \"Private\"".into(),
    );
    let replacement = File::new(
        &db,
        "localisation/replace/other_l_english.yml".into(),
        "﻿l_english:\n notify.custom_tooltip:0 \"Replacement\"".into(),
    );
    let project = Project::new(
        &db,
        "src/mod.pdx".into(),
        vec![
            script,
            file,
            replacement,
            french(&db, "test", " notify.custom_tooltip:0 \"French\""),
        ],
        pdx_rules::bundled(),
    );
    let checked = pdx_analysis::checked_mod(&db, project).unwrap();
    assert!(checked.output().localization.files.is_empty());
    assert_eq!(checked.output().localization.replacements.len(), 1);
    file.set_text(&mut db)
        .to("﻿l_english:\n notify.custom_tooltip:0 \"Different\"".into());
    let errors = diagnostics(&db, project);
    assert_eq!(errors.len(), 1, "{errors:?}");
    let conflict = &errors[0];
    assert_eq!(conflict.code, Code::LocalizationConflict);
    assert_eq!(&conflict.location.path, script.path(&db));
    assert_eq!(&source[conflict.location.range.clone()], "\"Private\"");
    assert_eq!(&conflict.related[0].path, file.path(&db));
    assert_eq!(conflict.arguments, [Id("notify.custom_tooltip".into())]);
    assert!(pdx_analysis::checked_mod(&db, project).is_none());
}

#[test]
fn localization_output_cannot_overwrite_a_copy() {
    let db = Database::default();
    let script = File::new(
        &db,
        "src/mod.pdx".into(),
        r#"notify: scripted_effect = { custom_tooltip = "Hello" }"#.into(),
    );
    let mut inventory = pdx_analysis::FileInventory::default();
    let path = std::path::Path::new("localisation/english/MOD_l_english.yml");
    inventory.insert(path);
    let project = Project::builder("src/mod.pdx".into(), vec![script], pdx_rules::bundled())
        .inventory(inventory)
        .new(&db);
    let errors = diagnostics(&db, project);
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(errors[0].code, Code::OutputConflict);
    assert_eq!(errors[0].related[0].path, path);
}

#[test]
fn a_tooltip_parameter_and_a_literal_dollar_do_not_hide_a_missing_key() {
    let db = Database::default();
    let source = r#"notify: scripted_effect = {
        custom_tooltip_with_params = {
            description = "$amount$ costs $5,$missing_key$"
            description_parameters = { amount = 1 }
        }
    }"#;
    let file = File::new(&db, "src/mod.pdx".into(), source.into());
    let project = Project::builder("src/mod.pdx".into(), vec![file], pdx_rules::bundled())
        .complete(true)
        .new(&db);
    let errors = diagnostics(&db, project);
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(errors[0].code, Code::UnknownReference);
    assert_eq!(&source[errors[0].location.range.clone()], "missing_key");
}

#[test]
fn fixed_name_distinguishes_absence_self_reference_and_inline_text() {
    let mut db = Database::default();
    let source = |fields: &str| format!("tech_resonance: technology = {{ {fields} }}");
    let script = File::new(&db, "src/mod.pdx".into(), source("").into());
    let file = french(&db, "test", "");
    let project = Project::builder(
        "src/mod.pdx".into(),
        vec![script, file],
        pdx_rules::bundled(),
    )
    .complete(true)
    .new(&db);
    let missing = |db: &Database| {
        diagnostics(db, project)
            .iter()
            .filter(|d| {
                d.code == Code::UnknownReference
                    && d.arguments.first() == Some(&Id("tech_resonance".into()))
            })
            .cloned()
            .collect::<Vec<_>>()
    };
    let absent = missing(&db);
    assert_eq!(absent.len(), 1);
    assert_eq!(absent[0].severity, Severity::Warning);
    assert_eq!(absent[0].location.range.start, 0);

    script
        .set_text(&mut db)
        .to(source("name = tech_resonance").into());
    let explicit = missing(&db);
    assert_eq!(explicit.len(), 1);
    assert_eq!(explicit[0].severity, Severity::Error);
    assert_eq!(
        explicit[0].location.range.start,
        script.text(&db).rfind("tech_resonance").unwrap()
    );
    file.set_text(&mut db)
        .to("﻿l_french:\n tech_resonance:0 \"Nom\"".into());
    assert!(missing(&db).is_empty());
    file.set_text(&mut db).to("﻿l_french:\n".into());
    script
        .set_text(&mut db)
        .to(source(r#"name = "tech_resonance""#).into());
    assert!(missing(&db).is_empty());
    assert_eq!(
        missing_localization_counts(&db, project)["technology"],
        [0, 0, 1]
    );
}

#[test]
fn fixed_fields_follow_subtypes_and_validate_explicit_targets() {
    let mut db = Database::default();
    let rules = Rules::load(&[(
        "test.cwt",
        r#"
    types = { type[example] = {
        path = "game/common/example"
        subtype[rare] = { rare = yes }
        localisation = {
            subtype[rare] = {
                ## optional
                label = "prefix_$_label|u"
            }
        }
    } }
    example = { rare = bool }
    "#,
    )])
    .unwrap();
    let script = File::new(
        &db,
        "src/mod.pdx".into(),
        "probe: example = { rare = yes label = MISSING }".into(),
    );
    let project = Project::builder("src/mod.pdx".into(), vec![script], rules.into())
        .complete(true)
        .new(&db);
    let errors = diagnostics(&db, project);
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(errors[0].code, Code::UnknownReference);
    assert_eq!(errors[0].arguments[0], Id("MISSING".into()));

    script
        .set_text(&mut db)
        .to(r#"probe: example = { rare = yes label = "Hello" }"#.into());
    assert!(diagnostics(&db, project).is_empty());
    assert!(
        facts(&db, project)
            .localization
            .usable
            .contains_key("PREFIX_PROBE_LABEL")
    );
    for (fields, code) in [
        ("rare = no label = key", Code::UnknownField),
        ("rare = yes label = {}", Code::InvalidValue),
        ("rare = yes label > key", Code::InvalidOperator),
        (
            r#"rare = yes label = "First" label = "Second""#,
            Code::DuplicateField,
        ),
    ] {
        script
            .set_text(&mut db)
            .to(format!("probe: example = {{ {fields} }}").into());
        let errors = diagnostics(&db, project);
        assert_eq!(errors.len(), 1, "{fields}: {errors:?}");
        assert_eq!(errors[0].code, code, "{fields}");
    }
}

#[test]
fn fixed_entries_defer_to_matching_files_and_report_both_conflict_locations() {
    let mut db = Database::default();
    let rules = Rules::load(&[(
        "test.cwt",
        r#"
    types = { type[example] = {
        path = "game/common/example"
        localisation = { name = "$" desc = "$_desc" }
    } }
    "#,
    )])
    .unwrap();
    let source = r#"probe: example = { name = "Probe" desc = shared }"#;
    let script = File::new(&db, "src/mod.pdx".into(), source.into());
    let english = File::new(
        &db,
        "localisation/text_l_english.yml".into(),
        "﻿l_english:\n probe:0 \"Probe\"".into(),
    );
    let translated = french(
        &db,
        "text",
        " shared:0 \"Partagé\"\n probe_desc:0 \"$shared$\"",
    );
    let project = Project::builder(
        "src/mod.pdx".into(),
        vec![script, english, translated],
        rules.into(),
    )
    .complete(true)
    .new(&db);
    assert!(diagnostics(&db, project).is_empty());
    let checked = pdx_analysis::checked_mod(&db, project).unwrap();
    assert!(checked.output().localization.files.is_empty());
    assert_eq!(checked.output().localization.omitted.len(), 2);
    english
        .set_text(&mut db)
        .to("﻿l_english:\n probe:0 \"Another\"".into());
    translated
        .set_text(&mut db)
        .to("﻿l_french:\n shared:0 \"Partagé\"\n probe_desc:0 \"Autre\"".into());
    let errors = diagnostics(&db, project);
    assert_eq!(errors.len(), 2, "{errors:?}");
    for (file, key, value) in [
        (english, "probe", r#""Probe""#),
        (translated, "probe_desc", "shared"),
    ] {
        let error = errors
            .iter()
            .find(|e| e.arguments == [Id(key.into())])
            .unwrap();
        assert_eq!(error.code, Code::LocalizationConflict);
        assert_eq!(&error.location.path, script.path(&db));
        assert_eq!(&source[error.location.range.clone()], value);
        assert_eq!(&error.related[0].path, file.path(&db));
        assert_eq!(&file.text(&db)[error.related[0].range.clone()], key);
    }
}

#[test]
fn native_enum_fields_take_priority_over_fixed_names() {
    let db = Database::default();
    let rules = Rules::load(&[(
        "test.cwt",
        r#"
        enums = { enum[native_field] = { name } }
        types = { type[example] = {
            path = "game/common/example"
            localisation = { name = "$" desc = "$_desc" }
        } }
        example = { enum[native_field] = bool }
    "#,
    )])
    .unwrap();
    let script = File::new(
        &db,
        "src/mod.pdx".into(),
        r#"probe: example = { name = yes desc = "Added" }"#.into(),
    );
    let file = french(&db, "test", " probe:0 \"Probe\"");
    let project = Project::builder("src/mod.pdx".into(), vec![script, file], rules.into())
        .complete(true)
        .new(&db);
    let errors = diagnostics(&db, project);
    assert!(errors.is_empty(), "{errors:?}");
    let checked = pdx_analysis::checked_mod(&db, project).unwrap();
    let omitted = &checked.output().localization.omitted;
    assert_eq!(omitted.len(), 1);
    assert_eq!(
        &script.text(&db)[omitted.iter().next().unwrap().range.clone()],
        r#"desc = "Added""#
    );
}

#[test]
fn library_translation_cannot_turn_two_links_into_a_loop() {
    let db = Database::default();
    let rules = Rules::load(&[(
        "test.cwt",
        r#"
        types = { type[example] = { path = "game/common/example" localisation = { name = "$" } } }
    "#,
    )])
    .unwrap();
    let file = french(&db, "test", " a:0 \"A\"");
    let vanilla = Project::new(&db, "mod.pdx".into(), vec![file], pdx_rules::bundled());
    let script = File::new(
        &db,
        "src/mod.pdx".into(),
        "a: example = { name = b } b: example = { name = a }".into(),
    );
    let project = Project::builder("src/mod.pdx".into(), vec![script], rules.into())
        .vanilla(Some(facts(&db, vanilla).into()))
        .new(&db);
    assert!(pdx_analysis::checked_mod(&db, project).is_none());
    assert!(
        diagnostics(&db, project)
            .iter()
            .any(|d| d.code == Code::InvalidValue)
    );
}

#[test]
fn link_targets_cannot_change_meaning_inside_dollar_signs() {
    let mut db = Database::default();
    let rules = Rules::load(&[(
        "test.cwt",
        r#"
        types = { type[example] = { path = "game/common/example" localisation = { name = "$" } } }
    "#,
    )])
    .unwrap();
    let file = french(
        &db,
        "test",
        " shared|Y:0 \"Formatted\"\n shared:0 \"Plain\"",
    );
    let script = File::new(
        &db,
        "src/mod.pdx".into(),
        "probe: example = { name = shared|Y }".into(),
    );
    let project = Project::builder("src/mod.pdx".into(), vec![script, file], rules.into())
        .complete(true)
        .new(&db);
    let errors = diagnostics(&db, project);
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(errors[0].code, Code::InvalidValue);
    script
        .set_text(&mut db)
        .to("probe: example = { name = shared }".into());
    assert!(diagnostics(&db, project).is_empty());
}

#[test]
fn invalid_language_blocks_point_to_the_offending_fields() {
    let mut db = Database::default();
    let script = File::new(&db, "src/mod.pdx".into(), "".into());
    let project = Project::new(
        &db,
        "src/mod.pdx".into(),
        vec![script],
        pdx_rules::bundled(),
    );
    for (body, code, span) in [
        ("", Code::InvalidValue, "{  }"),
        ("key = pinned", Code::InvalidValue, "{ key = pinned }"),
        (r#"klingon = "Text""#, Code::InvalidValue, "klingon"),
        (
            r#"english = "X" french = "Y" french = "Z""#,
            Code::DuplicateField,
            "french",
        ),
        (r#"key = @tip english = "X""#, Code::InvalidValue, "@tip"),
        (
            r#"key = prefix_$PARAM$ english = "X""#,
            Code::InvalidValue,
            "prefix_$PARAM$",
        ),
        ("english = unquoted", Code::InvalidValue, "unquoted"),
        ("english = {}", Code::InvalidValue, "{}"),
        (r#"english > "X""#, Code::InvalidOperator, ">"),
        (
            r#"key = x key = y french = "Y""#,
            Code::DuplicateField,
            "key",
        ),
        (r#"key = {} english = "Y""#, Code::InvalidValue, "{}"),
        (r#"english = "X" stray"#, Code::InvalidValue, "stray"),
    ] {
        let source = format!("notify: scripted_effect = {{ custom_tooltip = {{ {body} }} }}");
        script.set_text(&mut db).to(source.clone().into());
        let errors = diagnostics(&db, project);
        assert_eq!(errors.len(), 1, "{body}: {errors:?}");
        let error = &errors[0];
        assert_eq!(error.code, code, "{body}");
        assert_eq!(error.severity, Severity::Error);
        assert_eq!(&source[error.location.range.clone()], span, "{body}");
        if code == Code::DuplicateField {
            assert_eq!(error.related[0].range.start, source.find(span).unwrap());
            assert_eq!(error.location.range.start, source.rfind(span).unwrap());
        }
    }
    let tech = r#"tech_x: technology = {
        name = { key = tech_x english = "X" }
        area = physics tier = 2 category = { particles } cost = 100 weight = 10
    }"#;
    script.set_text(&mut db).to(tech.into());
    let errors = diagnostics(&db, project);
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(errors[0].code, Code::ForbiddenField);
    assert_eq!(&tech[errors[0].location.range.clone()], "key");
}

#[test]
fn a_pin_cannot_claim_another_slots_key_even_with_the_same_text() {
    let mut db = Database::default();
    let file = File::new(&db, "src/mod.pdx".into(), "".into());
    let project = Project::new(&db, "src/mod.pdx".into(), vec![file], pdx_rules::bundled());
    for other in [r#""X""#, r#"{ key = notify.custom_tooltip english = "X" }"#] {
        let source = format!(
            r#"notify: scripted_effect = {{
            custom_tooltip = {other}
            custom_tooltip = {{ key = notify.custom_tooltip english = "X" french = "Y" }}
        }}"#
        );
        file.set_text(&mut db).to(source.clone().into());
        let errors = diagnostics(&db, project);
        assert_eq!(errors.len(), 1, "{errors:?}");
        let error = &errors[0];
        assert_eq!(error.code, Code::DuplicateLocalizationKey);
        assert_eq!(
            &source[error.location.range.clone()],
            "notify.custom_tooltip"
        );
        assert!(error.related[0].range.start < error.location.range.start);
    }
}

#[test]
fn translated_text_tracks_hand_written_entries_and_reference_ranges() {
    let mut db = Database::default();
    let source = r#"notify: scripted_effect = {
        custom_tooltip = { english = "Hello" french = "Salut $who$" }
    }"#;
    let script = File::new(&db, "src/mod.pdx".into(), source.into());
    let file = french(
        &db,
        "manual",
        " notify.custom_tooltip:0 \"Salut $who$\"\n who:0 \"Toi\"",
    );
    let project = Project::builder(
        "src/mod.pdx".into(),
        vec![script, file],
        pdx_rules::bundled(),
    )
    .complete(true)
    .new(&db);
    let checked = pdx_analysis::checked_mod(&db, project).unwrap();
    let output = &checked.output().localization;
    assert_eq!(output.files.len(), 1);
    assert_eq!(output.files.values().next().unwrap().language, "l_english");
    assert_eq!(output.replacements.len(), 1);
    file.set_text(&mut db)
        .to("﻿l_french:\n notify.custom_tooltip:0 \"Autre\"".into());
    let errors = diagnostics(&db, project);
    assert_eq!(errors.len(), 2, "{errors:?}");
    let conflict = errors
        .iter()
        .find(|e| e.code == Code::LocalizationConflict)
        .unwrap();
    assert_eq!(&source[conflict.location.range.clone()], r#""Salut $who$""#);
    assert_eq!(&conflict.related[0].path, file.path(&db));
    assert_eq!(
        &file.text(&db)[conflict.related[0].range.clone()],
        "notify.custom_tooltip"
    );
    let missing = errors
        .iter()
        .find(|e| e.code == Code::UnknownReference)
        .unwrap();
    assert_eq!(&source[missing.location.range.clone()], "who");
}

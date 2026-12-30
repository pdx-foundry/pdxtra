use pdx_analysis::{Database, File, Project, Setter, diagnostics, rename_at};

fn project(db: &Database, source: &str, extra: &[(&str, &str)]) -> Project {
    let entry = "src/mod.pdx";
    let files = std::iter::once((entry, source))
        .chain(extra.iter().copied())
        .map(|(path, text)| File::new(db, path.into(), text.into()))
        .collect();
    Project::builder(entry.into(), files, pdx_rules::bundled())
        .complete(true)
        .new(db)
}

#[test]
fn every_country_site_selects_the_same_literal_edits() {
    let db = Database::default();
    let source = r#"country_flag = surveyed
planet_flag = surveyed
planet_flag = fresh
scripted_trigger knows<country>(FLAG: country_flag) { has_country_flag = $FLAG$ }
country_event = { id = test.1 immediate = { set_country_flag = surveyed } }
# surveyed
country_event = { id = test.2 title = "surveyed" }"#;
    let legacy = r#"country_event = { id = test.3 trigger = {
        knows = { FLAG = surveyed }
        has_country_flag = surveyed
        timed_flag_days_left = { flag = surveyed value > 0 }
        capital_scope = { timed_flag_days_left = { flag = surveyed value > 0 } }
    } }"#;
    let p = project(&db, source, &[("events/test.txt", legacy)]);
    let expected: Vec<_> = [(1, vec![0, 1, 2]), (0, vec![0, 2])]
        .into_iter()
        .flat_map(|(i, ns)| {
            let file = p.files(&db)[i];
            ns.into_iter().map(move |n| (file, n))
        })
        .map(|(file, n)| {
            let start = file.text(&db).match_indices("surveyed").nth(n).unwrap().0;
            pdx_analysis::Location {
                path: file.path(&db).clone(),
                range: start..start + 8,
            }
        })
        .collect();
    for loc in &expected {
        for new in [None, Some("fresh")] {
            let plan = rename_at(&db, p, &loc.path, loc.range.start, new)
                .unwrap_or_else(|e| panic!("{e}: {:?}", diagnostics(&db, p)));
            assert_eq!(plan.selection, loc.range);
            assert_eq!(plan.locations, expected);
        }
    }
}

#[test]
fn typed_ids_and_callers() {
    for (id, new, source) in [
        (
            "tech_a",
            "tech_b",
            "tech_a: technology = {} tech_c: technology = { prerequisites = { tech_a } }",
        ),
        (
            "test.1",
            "test.2",
            "country_event = { id = test.1 } country_event = { id = test.3 immediate = { country_event = { id = test.1 } } }",
        ),
        (
            "my_check",
            "new_check",
            "my_check: scripted_trigger = {} country_event = { id = test.3 trigger = { my_check = yes } }",
        ),
        (
            "GREETING",
            "HELLO",
            r#"country_event = { id = test.1 title = { key = GREETING english = "Hello" } } country_event = { id = test.2 title = "See $GREETING$" }"#,
        ),
    ] {
        let db = Database::default();
        let p = project(&db, source, &[]);
        for (offset, _) in source.match_indices(id) {
            let plan = rename_at(&db, p, p.entry(&db), offset, Some(new))
                .unwrap_or_else(|e| panic!("{id} {e} {:?}", diagnostics(&db, p)));
            assert_eq!(plan.locations.len(), 2, "{id}");
        }
    }
}

#[test]
fn shared_inline_literals_have_to_agree() {
    let db = Database::default();
    let template = "timed_flag_days_left = { flag = surveyed value > 0 }";
    for second in ["country", "planet"] {
        let source = format!(
            "country_flag = surveyed\nplanet_flag = surveyed\ncountry_event = {{ id = test.1 trigger = {{ inline_script = check }} }}\n{second}_event = {{ id = test.2 trigger = {{ inline_script = check }} }}"
        );
        let p = project(
            &db,
            &source,
            &[("common/inline_scripts/check.txt", template)],
        );
        for new in [None, Some("fresh")] {
            let result = rename_at(&db, p, p.entry(&db), source.find("surveyed").unwrap(), new);
            if second == "country" {
                assert_eq!(
                    result
                        .unwrap_or_else(|e| panic!("{e} {:?}", diagnostics(&db, p)))
                        .locations
                        .len(),
                    2
                );
            } else {
                assert!(result.is_err());
            }
        }
    }
}

#[test]
fn unsafe_selections_never_produce_partial_plans() {
    let mut db = Database::default();
    for (name, source) in [
        ("surveyed", "# surveyed"),
        (
            "surveyed",
            "probe: scripted_trigger = { has_country_flag = surveyed }",
        ),
        (
            "surveyed",
            "country_flag = surveyed\ncountry_flag = surveyed",
        ),
        (
            "prefix_contact",
            "country_flag = prefix_contact\nprobe: scripted_trigger = { has_country_flag = prefix_$NAME$ } country_event = { id = test.1 trigger = { probe = { NAME = contact } } }",
        ),
        (
            "surveyed",
            "country_flag = surveyed\ncountry_event = { id = test.1 trigger = { inline_script = missing } }",
        ),
        (
            "test.1",
            r#"country_event = { id = test.1 title = "Generated" }"#,
        ),
    ] {
        let p = project(&db, source, &[]);
        for new in [None, Some("fresh")] {
            assert!(
                !rename_at(&db, p, p.entry(&db), source.find(name).unwrap(), new)
                    .unwrap_err()
                    .is_empty(),
                "{source}"
            );
        }
    }
    let p = project(&db, "country_flag = surveyed\ncountry_flag = taken", &[]);
    for new in ["", "--", "bad id", "$PARAM$", "a#b", "taken"] {
        assert!(rename_at(&db, p, p.entry(&db), 16, Some(new)).is_err());
    }
    p.set_complete(&mut db).to(false);
    assert!(rename_at(&db, p, p.entry(&db), 16, None).is_err());
    p.set_complete(&mut db).to(true);
    p.set_missing_dependency(&mut db).to(true);
    assert!(rename_at(&db, p, p.entry(&db), 16, None).is_err());
}

#[test]
fn typed_parameter_defaults_are_uses_too() {
    let db = Database::default();
    let source = "country_flag = surveyed\nscripted_trigger known<country>(FLAG: country_flag = surveyed) { has_country_flag = $FLAG$ }";
    let p = project(&db, source, &[]);
    let plan = rename_at(&db, p, p.entry(&db), 15, Some("explored")).unwrap();
    assert_eq!(plan.locations.len(), 2);
    assert_eq!(
        plan.locations[1].range.start,
        source.rfind("surveyed").unwrap()
    );
}

#[test]
fn implicit_localization_and_provider_collisions_are_not_local_edits() {
    let mut db = Database::default();
    let p = project(
        &db,
        "tech_a: technology = {}",
        &[(
            "localisation/test_l_english.yml",
            "\u{feff}l_english:\n tech_a:0 \"Technology\"",
        )],
    );
    for file in p.files(&db) {
        let start = file.text(&db).find("tech_a").unwrap();
        assert!(
            rename_at(&db, p, file.path(&db), start, None)
                .unwrap_err()
                .contains("localization")
        );
    }
    let p = project(&db, "country_flag = surveyed", &[]);
    for provider in ["game", "mod"] {
        for name in ["surveyed", "taken"] {
            let mut facts = pdx_analysis::Facts::default();
            facts
                .values
                .entry("country_flag".into())
                .or_default()
                .insert(name.into());
            if provider == "game" {
                p.set_vanilla(&mut db).to(Some(facts.into()));
            } else {
                p.set_vanilla(&mut db).to(None);
                p.set_dependencies(&mut db)
                    .to(vec![("mod".into(), facts.into())]);
            }
            assert!(rename_at(&db, p, p.entry(&db), 15, Some("taken")).is_err());
            assert_eq!(
                rename_at(&db, p, p.entry(&db), 15, None).is_err(),
                name == "surveyed"
            );
        }
    }
}

#[test]
fn dynamic_flags_and_namespaces_cannot_change_implicitly() {
    let db = Database::default();
    let source = "country_flag = host_\nlisten: scripted_trigger = { [[ENABLE] has_country_flag = host_0 ] }";
    let p = project(&db, source, &[]);
    assert!(
        rename_at(&db, p, p.entry(&db), 15, None)
            .unwrap_err()
            .contains("numeric")
    );
    let event = "namespace = probe\ncountry_event = { id = probe.1 }";
    let p = project(&db, event, &[]);
    let offset = event.find("probe.1").unwrap();
    for invalid in ["other.1", "probe.id", "probe.2.1"] {
        assert!(rename_at(&db, p, p.entry(&db), offset, Some(invalid)).is_err());
    }
}

#[test]
fn tiered_trait_and_fallback_translation_stay_linked() {
    let db = Database::default();
    let p = project(
        &db,
        "",
        &[
            (
                "common/traits/a.txt",
                "wrecker_2 = { leader_class = { commander } }",
            ),
            (
                "localisation/test_l_english.yml",
                "\u{feff}l_english:\n wrecker:0 \"Leader\"",
            ),
        ],
    );
    for file in &p.files(&db)[1..] {
        let offset = file.text(&db).find("wrecker").unwrap();
        assert!(rename_at(&db, p, file.path(&db), offset, None).is_err());
    }
}

#[test]
fn a_field_that_also_accepts_a_precursor_is_ambiguous() {
    let db = Database::default();
    let p = project(
        &db,
        "star_flag = ancient\nancient: precursor = {} t: scripted_trigger = { has_star_flag = ancient }",
        &[],
    );
    assert!(
        rename_at(&db, p, p.entry(&db), 12, None)
            .unwrap_err()
            .contains("meaning")
    );
}

#[test]
fn every_file_must_supply_an_exact_author_spelling() {
    let mut db = Database::default();
    let source = "country_flag = prefix_contact";
    let paths = ["events/a.txt", "events/b.txt", "events/c.txt"];
    let template = "has_country_flag = prefix_$NAME$";
    let mut extra = vec![("common/inline_scripts/check.txt", template)];
    for path in paths {
        extra.push((path, ""));
    }
    let p = project(&db, source, &extra);
    let bad = "country_event = { id = test.1 trigger = { inline_script = { script = check NAME = contact } } }";
    let files = p.files(&db).clone();
    for &file in &files[2..] {
        file.set_text(&mut db).to(bad.into());
        for new in [None, Some("explored")] {
            assert!(rename_at(&db, p, p.entry(&db), 15, new).is_err());
            assert_eq!(&**file.text(&db), bad);
            assert_eq!(&**p.files(&db)[0].text(&db), source);
        }
        file.set_text(&mut db).to("".into());
    }
}

#[test]
fn native_defaults_and_computed_calls_are_not_whole_arguments() {
    for (id, source) in [
        (
            "surveyed",
            "country_flag = surveyed\nt: scripted_trigger = { has_country_flag = $FLAG|surveyed$ } country_event = { id = test.1 trigger = { t = yes } }",
        ),
        (
            "is_surveyed",
            "is_surveyed: scripted_trigger = {}\nt: scripted_trigger = { is_$NAME$ = yes } country_event = { id = test.1 trigger = { t = { NAME = surveyed } } }",
        ),
    ] {
        let db = Database::default();
        let p = project(&db, source, &[]);
        let offset = source.find(id).unwrap();
        assert!(
            rename_at(&db, p, p.entry(&db), offset, None).is_err(),
            "{source}"
        );
    }
}

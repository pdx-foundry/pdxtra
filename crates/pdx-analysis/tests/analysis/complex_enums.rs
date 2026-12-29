use pdx_analysis::{
    Argument::*, Code, Database, Facts, File, Project, Setter, diagnostics, facts,
    resolved_references,
};
use pdx_rules::Rules;

const RULES: &str = r#"
types = { type[test] = { path = game/common/test } }
enums = {
    complex_enum[policy_flag] = {
        path = "game/common/policies"
        name = { option = { policy_flags = { enum_name } } }
    }
    complex_enum[option_name] = {
        path = "game/common/policies"
        name = { option = { name = enum_name } }
    }
    complex_enum[policy_key] = {
        path = "game/common/policies"
        start_from_root = yes
        name = { enum_name = {} }
    }
    complex_enum[asset] = { path = "game/gfx/models" name = { name = enum_name } }
}
test = {
    flag = enum[policy_flag]
    keys = { enum[policy_key] = bool }
    options = { enum[option_name] }
}
"#;

fn project(db: &Database, files: &[(&str, &str)]) -> Project {
    let files = files
        .iter()
        .map(|&(path, text)| File::new(db, path.into(), text.into()))
        .collect();
    Project::new(
        db,
        "mod.pdx".into(),
        files,
        Rules::load(&[("test.cwt", RULES)]).unwrap().into(),
    )
}

#[test]
fn marked_counters_are_collected_only_for_their_destination() {
    let db = Database::default();
    let source = "
        hunt: mission = { picture = $PICTURE$ counter = { caught = { max = 1 } } }
        trials: event_chain = { counter = { completed = { max = 5 } } }
        advance: scripted_effect = {
            add_mission_counter = { mission = hunt counter = caught amount = 1 }
            add_event_chain_counter = { event_chain = trials counter = completed amount = 1 }
            add_mission_counter = { mission = hunt counter = cauhgt amount = 1 }
            add_event_chain_counter = { event_chain = trials counter = caught amount = 1 }
        }";
    let file = File::new(&db, "mod.pdx".into(), source.into());
    let p = Project::builder("mod.pdx".into(), vec![file], pdx_rules::bundled())
        .complete(true)
        .new(&db);
    let members = facts(&db, p).enum_members;
    assert_eq!(members["mission_counter"], ["caught".into()].into());
    assert_eq!(members["event_chain_counter"], ["completed".into()].into());
    let errors: Vec<_> = diagnostics(&db, p)
        .iter()
        .filter(|d| d.severity == pdx_analysis::Severity::Error)
        .map(|d| {
            assert_eq!(d.code, Code::UnknownReference);
            (&source[d.location.range.clone()], &d.arguments[1])
        })
        .collect();
    assert_eq!(
        errors,
        [
            ("cauhgt", &ExpectedKind("mission_counter".into())),
            ("caught", &ExpectedKind("event_chain_counter".into())),
        ]
    );
}

#[test]
fn marked_enums_see_the_same_roots_and_fields_as_plain_files() {
    let db = Database::default();
    let rules = std::sync::Arc::new(Rules::load(&[("test.cwt", r#"
        types = {
            ## type_key_filter = native
            type[choice] = { path = game/common/choices skip_root_key = choices name_field = name }
            type[tags] = { path = game/common/tags type_per_file = yes }
        }
        enums = {
            complex_enum[ids] = {
                path = game/common/choices start_from_root = yes
                name = { choices = { native = { name = enum_name } } }
            }
            complex_enum[keys] = { path = game/common/choices name = { enum_name = {} } }
            complex_enum[tags] = { path = game/common/tags start_from_root = yes name = { enum_name } }
        }
    "#)]).unwrap());
    let members = |files| {
        let p = Project::new(&db, "mod.pdx".into(), files, rules.clone());
        facts(&db, p).enum_members
    };
    let marked = members(vec![File::new(
        &db,
        "mod.pdx".into(),
        "trade: choice = {} options: tags = { open closed }".into(),
    )]);
    let plain = members(vec![
        File::new(
            &db,
            "common/choices/mod.txt".into(),
            "choices = { native = { name = trade } }".into(),
        ),
        File::new(&db, "common/tags/options.txt".into(), "open closed".into()),
    ]);
    assert_eq!(plain["ids"], ["trade".into()].into());
    assert_eq!(plain["keys"], ["native".into()].into());
    assert_eq!(plain["tags"], ["open".into(), "closed".into()].into());
    assert_eq!(marked, plain);
}

#[test]
fn collects_expanded_lists_keys_and_values_and_checks_inner_spans() {
    let mut db = Database::default();
    let source =
        r#"probe: test = { flag = "opne" keys = { trade = yes } options = { allow deny } }"#;
    let p = project(
        &db,
        &[
            ("mod.pdx", source),
            (
                "common/policies/nested/test.txt",
                "trade = { inline_script = choice }",
            ),
            (
                "common/inline_scripts/choice.txt",
                r#"option = { name = "allow" policy_flags = { open closed open } }"#,
            ),
            (
                "common/policies_extra/test.txt",
                "other = { option = { name = deny policy_flags = { opne } } }",
            ),
            ("gfx/models/test.txt", "model = { name = ship }"),
        ],
    );
    let members = facts(&db, p).enum_members;
    assert_eq!(
        members["policy_flag"],
        ["open".into(), "closed".into()].into()
    );
    assert_eq!(members["option_name"], ["allow".into()].into());
    assert_eq!(members["policy_key"], ["trade".into()].into());
    assert!(!members.contains_key("asset"));
    assert!(diagnostics(&db, p).is_empty());
    p.set_complete(&mut db).to(true);
    let errors = diagnostics(&db, p);
    assert_eq!(errors.len(), 2, "{errors:?}");
    assert!(errors.iter().all(|d| d.code == Code::UnknownReference));
    assert_eq!(&source[errors[0].location.range.clone()], "opne");
    assert_eq!(
        errors[0].arguments,
        [
            Id("opne".into()),
            ExpectedKind("policy_flag".into()),
            SuggestedId("open".into())
        ]
    );
    assert_eq!(&source[errors[1].location.range.clone()], "deny");
    assert_eq!(resolved_references(&db, p).len(), 2);
}

#[test]
fn changing_an_enum_in_another_file_updates_membership_and_suggestion_spelling() {
    let mut db = Database::default();
    let p = project(
        &db,
        &[
            (
                "mod.pdx",
                "probe: test = { flag = OPEN keys = { trade = yes } options = {} }",
            ),
            (
                "common/policies/test.txt",
                "trade = { option = { policy_flags = { open } } }",
            ),
        ],
    );
    p.set_complete(&mut db).to(true);
    let file = p.files(&db)[1];
    assert!(diagnostics(&db, p).is_empty());

    for spelling in ["opens", "Opens"] {
        let text = format!("trade = {{ option = {{ policy_flags = {{ {spelling} }} }} }}");
        file.set_text(&mut db).to(text.into());
        let errors = diagnostics(&db, p);
        assert_eq!(errors.len(), 1);
        assert_eq!(
            errors[0].arguments,
            [
                Id("OPEN".into()),
                ExpectedKind("policy_flag".into()),
                SuggestedId(spelling.into()),
            ]
        );
    }
    file.set_text(&mut db).to("trade = {}".into());
    assert!(diagnostics(&db, p).is_empty());
}

#[test]
fn libraries_supply_members_without_reexport_and_empty_sets_are_unchecked() {
    let mut db = Database::default();
    let p = project(
        &db,
        &[(
            "mod.pdx",
            "probe: test = { flag = OPEN keys = { trad = yes } options = { dependency } }",
        )],
    );
    let mut dependency = Facts::default();
    dependency
        .enum_members
        .insert("option_name".into(), ["dependency".into()].into());
    p.set_dependencies(&mut db)
        .to(vec![("lib".into(), dependency.into())]);
    assert!(resolved_references(&db, p).is_empty());
    p.set_vanilla(&mut db).to(Some(Facts::default().into()));
    assert!(diagnostics(&db, p).is_empty());
    let mut vanilla = Facts::default();
    vanilla
        .enum_members
        .insert("policy_flag".into(), ["open".into()].into());
    vanilla
        .enum_members
        .insert("policy_key".into(), ["trade".into()].into());
    p.set_vanilla(&mut db).to(Some(vanilla.into()));
    let errors = diagnostics(&db, p);
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(
        errors[0].arguments,
        [
            Id("trad".into()),
            ExpectedKind("policy_key".into()),
            SuggestedId("trade".into())
        ]
    );
    assert_eq!(resolved_references(&db, p).len(), 2);
    assert!(
        facts(&db, p)
            .enum_members
            .values()
            .all(|names| names.is_empty())
    );
}

#[test]
fn mutations_skip_declarations_and_values_with_unrestricted_alternatives() {
    let db = Database::default();
    let rules = Rules::load(&[(
        "test.cwt",
        r#"
        types = { type[planet] = { path = "game/common/planets" } }
        enums = {
            complex_enum[set] = { path = "game/common/planets" name = { set = enum_name } }
        }
        planet = { set = enum[set] uses = enum[set] uses = scalar required = enum[set] }
    "#,
    )])
    .unwrap();
    let rules = std::sync::Arc::new(rules);
    let script = File::new(
        &db,
        "common/inline_scripts/set.txt".into(),
        r#"set = "habitat""#.into(),
    );
    for (path, source) in [
        (
            "common/planets/test.txt",
            r#"one = { set = "habitat" uses = habitat required = habitat }"#,
        ),
        (
            "mod.pdx",
            r#"one: planet = { set = "habitat" uses = habitat required = habitat }"#,
        ),
        (
            "mod.pdx",
            "one: planet = { inline_script = set uses = habitat required = habitat }",
        ),
    ] {
        let file = File::new(&db, path.into(), source.into());
        let p = Project::builder("mod.pdx".into(), vec![file, script], rules.clone())
            .complete(true)
            .new(&db);
        assert!(diagnostics(&db, p).is_empty());
        let sites = resolved_references(&db, p);
        assert_eq!(sites.len(), 1, "{sites:?}");
        assert_eq!(
            sites[0].origin.source.range.start,
            source.rfind("habitat").unwrap()
        );
    }
}

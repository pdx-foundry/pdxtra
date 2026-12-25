use pdx_analysis::{Argument::*, Code, Database, File, Project, Setter, Severity, diagnostics};
use pdx_rules::Rules;

const RULES: &str = r#"
types = {
    type[technology] = { path = "game/common/technology" subtype[rare] = { rare = yes } }
    type[building] = {}
    type[sprite] = { path = "game/interface" }
    type[test] = {}
}
test = {
    prerequisites = { <technology> }
    keys = { <technology> = bool }
    alias_name[effect] = alias_match_left[effect]
    picture = <sprite>
}
alias[effect:grant] = { target = pre_<technology.rare>_suf }
"#;

fn project(db: &Database, source: &str, later: &str, complete: bool) -> (Project, File) {
    let file = File::new(db, "mod.pdx".into(), source.into());
    let other = File::new(db, "common/technology/later.txt".into(), later.into());
    let project = Project::builder(
        "mod.pdx".into(),
        vec![file, other],
        Rules::load(&[("test.cwt", RULES)]).unwrap().into(),
    )
    .complete(complete)
    .new(db);
    (project, other)
}

#[test]
fn wrong_kind_and_near_spelling_in_a_partially_expanded_block() {
    let source = "probe: test = { prerequisites = { tech_space_science_1 building_capital tech_space_sciense_1 tech_$TIER$ inline_script = missing } }
    building_capital: building = {}";
    let db = Database::default();
    for complete in [false, true] {
        let (p, _) = project(&db, source, "tech_space_science_1 = {}", complete);
        let errors: Vec<_> = diagnostics(&db, p)
            .iter()
            .filter(|d| d.code == Code::UnknownReference)
            .collect();
        if !complete {
            assert!(errors.is_empty());
            continue;
        }
        assert_eq!(errors.len(), 2);
        assert_eq!(errors[0].severity, Severity::Error);
        assert_eq!(
            &source[errors[0].location.range.clone()],
            "building_capital"
        );
        assert_eq!(
            errors[0].arguments,
            [
                Id("building_capital".into()),
                ExpectedKind("technology".into()),
                ActualKind("building".into())
            ]
        );
        assert_eq!(
            errors[1].arguments,
            [
                Id("tech_space_sciense_1".into()),
                ExpectedKind("technology".into()),
                SuggestedId("tech_space_science_1".into())
            ]
        );
    }
}

#[test]
fn keys_and_quoted_alias_templates_resolve_later_definitions_by_subtype() {
    let source = r#"probe: test = {
        prerequisites = { good }
        keys = { good = yes missing = no }
        grant = { target = pre_good_suf }
        grant = { target = "pre_other_suf" }
        picture = missing_sprite
    }
    good: technology = { rare = yes }
    other: technology = {}"#;
    let db = Database::default();
    let (p, _) = project(&db, source, "", true);
    let errors: Vec<_> = diagnostics(&db, p)
        .iter()
        .filter(|d| d.code == Code::UnknownReference)
        .collect();
    assert_eq!(
        errors
            .iter()
            .map(|d| &source[d.location.range.clone()])
            .collect::<Vec<_>>(),
        ["missing", "other"]
    );
    assert_eq!(
        errors[1].arguments[1],
        ExpectedKind("technology.rare".into())
    );
}

#[test]
fn creating_renaming_and_restoring_a_target_matches_fresh_analysis() {
    let source = "probe: test = { prerequisites = { target } keys = {} picture = ignored }";
    let mut db = Database::default();
    let (p, file) = project(&db, source, "", true);
    for (text, missing) in [
        ("", true),
        ("target = {}", false),
        ("renamed = {}", true),
        ("target = {}", false),
    ] {
        file.set_text(&mut db).to(text.into());
        let fresh = Database::default();
        let (baseline, _) = project(&fresh, source, text, true);
        let errors = diagnostics(&db, p);
        assert_eq!(errors, diagnostics(&fresh, baseline));
        assert_eq!(
            errors.iter().any(|d| d.code == Code::UnknownReference),
            missing
        );
    }
}

#[test]
fn bundled_rules_distinguish_building_sets_and_faction_actions_from_definitions() {
    let source = r#"
    probe: zone = {
        triggered_buildings = {
            included_building_sets = { research }
            included_buildings = { missing_building }
        }
    }
    script: scripted_effect = {
        faction_action = cancel_promote_faction
        execute_ideology_action = missing_action
    }
    "#;
    let db = Database::default();
    let file = File::new(&db, "mod.pdx".into(), source.into());
    let p = Project::builder("mod.pdx".into(), vec![file], pdx_rules::bundled())
        .complete(true)
        .new(&db);
    let errors: Vec<_> = diagnostics(&db, p)
        .iter()
        .filter(|d| d.code == Code::UnknownReference)
        .map(|d| &source[d.location.range.clone()])
        .collect();
    assert_eq!(errors, ["missing_action", "missing_building"]);
}

#[test]
fn named_swaps_and_case_insensitive_name_fields_supply_ids() {
    let rules = Rules::load(&[(
        "test.cwt",
        r#"
    types = {
        type[test] = {}
        type[special_project] = { name_field = key }
        type[tradition] = {}
        ## type_key_filter = tradition_swap
        type[swapped_tradition] = { base_type = tradition skip_root_key = any name_field = name }
    }
    test = { project = <special_project> traditions = { <tradition> } }
    "#,
    )])
    .unwrap();
    let db = Database::default();
    let source = r#"
    probe: test = { project = alpha traditions = { base alt unrelated } }
    special_project: special_project = { KEY = "alpha" }
    base: tradition = { tradition_swap = { name = alt } other = { name = unrelated } }
    "#;
    let file = File::new(&db, "mod.pdx".into(), source.into());
    let p = Project::builder("mod.pdx".into(), vec![file], rules.into())
        .complete(true)
        .new(&db);
    let errors = diagnostics(&db, p);
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(errors[0].arguments[0], Id("unrelated".into()));
}

#[test]
fn mixed_alternatives_only_check_applicable_references() {
    let rules = Rules::load(&[("test.cwt",r#"
    types = {
        type[test] = {}
        type[technology] = {}
        type[building] = {}
        type[job] = {}
        ## type_key_filter = swap
        type[swapped_job] = { base_type = job skip_root_key = { any swappable_data } name_field = name }
    }
    test = {
        keys = { <technology> = bool scalar = int }
        list = { enabled = bool <technology> }
        target = pre_<technology>_suf
        target = alt_<technology>
        job = <job>
        alias_name[effect] = alias_match_left[effect]
    }
    alias[effect:<technology>] = <building>
    "#)]).unwrap();
    let db = Database::default();
    let source = r#"
    probe: test = {
        keys = { missing = yes unrelated = 1 }
        list = { enabled $OP$ yes known }
        target = pre_typo_suf
        job = nested
        known = absent
    }
    known: technology = {}
    base: job = { swappable_data = { swap = { name = nested } } }
    "#;
    let file = File::new(&db, "mod.pdx".into(), source.into());
    let p = Project::builder("mod.pdx".into(), vec![file], rules.into())
        .complete(true)
        .new(&db);
    let errors: Vec<_> = diagnostics(&db, p)
        .iter()
        .filter(|d| d.code == Code::UnknownReference)
        .map(|d| &source[d.location.range.clone()])
        .collect();
    assert_eq!(errors, ["missing", "typo", "absent"]);
}

#[test]
fn reference_severity_uses_field_overrides_and_kind_defaults() {
    let rules = Rules::load(&[(
        "test.cwt",
        r#"
        types = {
            type[test] = { severity = warning }
            type[technology] = {}
        }
        test = {
            target = <technology>
            keys = {
                ## severity = info
                <technology> = bool
            }
            list = {
                ## severity = info
                <technology>
            }
        }
    "#,
    )])
    .unwrap();
    let db = Database::default();
    let source = "probe: test = { target = missing keys = { unknown = yes } list = { absent } }";
    let file = File::new(&db, "mod.pdx".into(), source.into());
    let project = Project::builder("mod.pdx".into(), vec![file], rules.into())
        .complete(true)
        .new(&db);
    let errors = diagnostics(&db, project);
    assert!(errors.iter().all(|d| d.code == Code::UnknownReference));
    assert_eq!(
        errors.iter().map(|d| d.severity).collect::<Vec<_>>(),
        [Severity::Warning, Severity::Info, Severity::Info]
    );
}

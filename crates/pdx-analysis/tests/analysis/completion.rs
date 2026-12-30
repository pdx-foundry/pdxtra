use pdx_analysis::{Completion, Database, File, Project, completions, diagnostics};
use pdx_rules::Rules;
use std::sync::Arc;

fn at(path: &str, marked: &str, rules: Arc<Rules>) -> Vec<Completion> {
    let (before, after) = marked.split_once('|').unwrap();
    let db = Database::default();
    let file = File::new(&db, path.into(), format!("{before}{after}").into());
    let project = Project::new(&db, path.into(), vec![file], rules);
    let before_check = diagnostics(&db, project).clone();
    let items = completions(&db, project, file, before.len());
    assert_eq!(&before_check, diagnostics(&db, project));
    items.clone()
}

#[test]
fn unfinished_technology_in_both_formats() {
    for (path, header) in [
        ("src/mod.pdx", "probe: technology = { "),
        ("common/technology/test.txt", "probe = { "),
    ] {
        let offers = |fields: &str| at(path, &format!("{header}{fields}"), pdx_rules::bundled());
        for (fields, replaced) in [
            ("area = |", ""),
            ("area = | tier = 2", ""),
            ("area = p|hy tier = 2", "phy"),
            ("area = \"phy|", "phy"),
            ("area = \"ph|y\" tier = 2", "phy"),
        ] {
            let items = offers(fields);
            assert_eq!(
                items
                    .iter()
                    .map(|item| item.label.as_str())
                    .collect::<Vec<_>>(),
                ["engineering", "physics", "society"],
                "{fields}"
            );
            let source = format!("{header}{fields}").replace('|', "");
            for item in items {
                assert_eq!(&source[item.range], replaced);
            }
        }
        let has_area = |fields| offers(fields).iter().any(|item| item.label == "area");
        assert!(has_area("|"));
        assert!(has_area("ar|ea = physics"));
        assert!(!has_area("area = physics |"));
        assert!(!has_area("| area = physics"));
        assert!(!has_area("unknown = { | }"));
        assert!(offers("bad = } # |").is_empty());
        assert!(offers("# area = |").is_empty());
        assert!(offers("unknown = \"free |text\"").is_empty());
    }
}

#[test]
fn offers_share_the_checkers_forms_and_counts() {
    let rules: Arc<_> = Rules::load(&[(
        "test.cwt",
        r#"
        types = { type[test] = { path = game/common/test subtype[rare] = { rare = yes } } }
        shared = { inherited = bool }
        ## inject = test.cwt@shared/*
        test = {
            rare = bool
            subtype[rare] = { bonus = bool }
            ## cardinality = 0..2
            repeat = bool
            alias_name[action] = alias_match_left[action]
        }
        alias[action:open] = single_alias_right[choice]
        single_alias[choice] = selected
        "#,
    )])
    .unwrap()
    .into();
    let labels = |fields: &str| {
        at(
            "src/mod.pdx",
            &format!("a: test = {{ {fields} }}"),
            rules.clone(),
        )
        .into_iter()
        .map(|item| item.label)
        .collect::<Vec<_>>()
    };
    assert_eq!(
        labels("rare = yes repeat = yes |"),
        ["bonus", "inherited", "open", "repeat"]
    );
    assert_eq!(
        labels("rare = no repeat = yes | repeat = no"),
        ["inherited", "open"]
    );
    assert_eq!(labels("open = |"), ["selected"]);
    assert_eq!(labels("inherited = |"), ["no", "yes"]);
    let db = Database::default();
    let valid = "a: test = { rare = yes repeat = yes repeat = no inherited = no bonus = yes open = selected }";
    let file = File::new(&db, "src/mod.pdx".into(), valid.into());
    let project = Project::new(&db, file.path(&db).clone(), vec![file], rules);
    assert!(
        diagnostics(&db, project).is_empty(),
        "{:?}",
        diagnostics(&db, project)
    );
}

#[test]
fn empty_alias_block_keeps_both_possible_forms() {
    let rules = Rules::load(&[(
        "test.cwt",
        r#"
        types = { type[test] = { path = game/common/test } }
        test = { alias_name[action] = alias_match_left[action] }
        alias[action:choose] = {
            ## cardinality = 0..1
            first = bool
        }
        alias[action:choose] = {
            ## cardinality = 0..1
            second = bool
        }
    "#,
    )])
    .unwrap();
    let results = at(
        "src/mod.pdx",
        "probe: test = { choose = { | } }",
        rules.into(),
    );
    assert_eq!(
        results
            .iter()
            .map(|item| item.label.as_str())
            .collect::<Vec<_>>(),
        ["first", "second"]
    );
}

#[test]
fn reject_incompatible_block_alternatives_in_either_order() {
    let rules = Arc::new(Rules::load(&[("test.cwt", r#"
        types = { type[test] = { path = game/common/test } }
        test = { choice = { marker = yes yes_field = bool } choice = { marker = no no_field = bool } }
    "#)]).unwrap());
    for marker in ["yes", "no"] {
        let source = format!("a: test = {{ choice = {{ marker = {marker} | }} }}");
        let items = at("src/mod.pdx", &source, rules.clone());
        assert_eq!(items.len(), 1, "{items:?}");
        assert_eq!(items[0].label, format!("{marker}_field"));
    }
}

#[test]
fn complete_targets_and_scripts_in_the_reaching_scope() {
    let source = r#"
        scripted_trigger planet_only<planet>() { always = yes }
        scripted_trigger country_only<country>() { always = yes }
        country_event = { id = probe.1 immediate = {
            save_event_target_as = home
            country_event = { id = probe.2 }
        } }
        country_event = { id = probe.2 trigger = { SLOT } }
    "#;
    let offers = |slot: &str| {
        at(
            "src/mod.pdx",
            &source.replace("SLOT", slot),
            pdx_rules::bundled(),
        )
    };
    for slot in ["from = { | }", "event_target:home = { | }"] {
        let items = offers(slot);
        assert!(items.iter().any(|item| item.label == "country_only"));
        assert!(
            !items.iter().any(|item| item.label == "planet_only"),
            "{slot}"
        );
    }
    let slot = "exists = event_target:ho|me.owner";
    let items = offers(slot);
    let home = items
        .iter()
        .find(|item| item.label == "event_target:home")
        .unwrap();
    assert_eq!(
        &source.replace("SLOT", slot).replace('|', "")[home.range.clone()],
        "event_target:home"
    );
    let save = source.replace("SLOT", "").replace(" = home", " = h|ome");
    assert!(at("src/mod.pdx", &save, pdx_rules::bundled()).is_empty());
}

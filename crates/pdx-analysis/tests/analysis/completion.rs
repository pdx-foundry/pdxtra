use pdx_analysis::{Completion, Database, File, Project, completions, diagnostics};
use pdx_rules::Rules;
use std::sync::Arc;

fn at(path: &str, marked: &str, rules: Arc<Rules>) -> Vec<Completion> {
    let (before, after) = marked.rsplit_once('|').unwrap();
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

fn suggestions(source: &str) -> std::collections::BTreeMap<String, String> {
    at("src/mod.pdx", source, pdx_rules::bundled())
        .into_iter()
        .map(|item| (item.label, item.detail))
        .collect()
}

#[test]
fn nested_links_follow_the_scope_stack() {
    let source = include_str!("../fixtures/scope-mismatch/valid.pdx");
    for (key, country) in [
        ("set_country_flag", true),
        ("set_planet_flag", false),
        ("set_country_flag = probe_seen }", true),
    ] {
        let items = suggestions(&source.replacen(key, &format!("| {key}"), 1));
        for name in ["capital_scope", "set_country_flag"] {
            assert_eq!(items.contains_key(name), country, "{key}: {name}");
        }
        assert!(items.contains_key("owner"));
        assert_eq!(items.contains_key("set_planet_flag"), !country);
    }
}

#[test]
fn uncertain_commands_keep_possible_signatures_and_show_requirements() {
    for contract in ["", "<country | planet>", "<planet>"] {
        let source = format!(
            r#"
            scripted_effect local_only<country>() {{ }}
            scripted_effect inferred() {{ set_country_flag = flag }}
            scripted_effect caller{contract}() {{ | }}
        "#
        );
        let items = suggestions(&source);
        for name in [
            "local_only",
            "inferred",
            "set_country_flag",
            "capital_scope",
        ] {
            if contract == "<planet>" {
                assert!(!items.contains_key(name), "{name}");
            } else {
                assert!(
                    items.get(name).is_some_and(|s| s.contains("country")),
                    "{contract} {name}: {:?}",
                    items.get(name)
                );
            }
        }
        assert!(items.contains_key("set_planet_flag"));
        assert!(!items.contains_key("is_inside_nebula"));
    }
}

#[test]
fn declared_slots_apply_to_selectors_and_all_script_inputs() {
    let items = suggestions(
        r#"
        scripted_effect matching<ship, from: system, fromfrom: country>() {}
        scripted_effect wrong<ship, from: country>() {}
        ship_event = { id = probe.1 from = system fromfrom = country immediate = { | } }
    "#,
    );
    assert!(items.contains_key("matching"));
    assert!(!items.contains_key("wrong"));

    let items = suggestions(
        r#"
        scripted_effect visit<ship>(TARGET: scope<country>) {}
        ship_event = { id = probe.1 from = system fromfrom = country
            immediate = { visit = { TARGET = | } }
        }
    "#,
    );
    assert!(items.contains_key("fromfrom"));
    assert!(!items.contains_key("from"));
    assert!(!items.contains_key("this"));
}

#[test]
fn scope_values_filter_link_results_and_replace_one_step() {
    let source = "country_event = { id = probe.1 immediate = { remove_communications = | } }";
    let items = suggestions(source);
    assert!(items.contains_key("owner"));
    assert!(!items.contains_key("capital_scope"));
    let source = source.replace("|", "capital_scope.ow|ner");
    let items = at("src/mod.pdx", &source, pdx_rules::bundled());
    let owner = items.iter().find(|item| item.label == "owner").unwrap();
    assert_eq!(&source.replace('|', "")[owner.range.clone()], "owner");
    assert!(!items.iter().any(|item| item.label == "overlord"));
}

#[test]
fn modifiers_use_the_selected_categories_and_scope() {
    let name = "all_technology_research_speed";
    let modifiers = suggestions("tech: technology = { modifier = { | } }");
    assert!(modifiers[name].contains("Countries"));
    assert!(!suggestions("tech: technology = { prerequisites = { | } }").contains_key(name));

    let rules = Rules::load(&[(
        "test.cwt",
        r#"
        types = { type[test] = { path = game/common/test } }
        modifier_categories = {
            Countries = { supported_scopes = { country } }
            Ships = { supported_scopes = { ship } }
        }
        modifiers = { local = { Countries } remote = { Ships } both = { Ships Countries } }
        alias[modifier:<modifier>] = float
        test = {
            ## push_scope = country
            bonus = { alias_name[modifier] = alias_match_left[modifier] }
        }
    "#,
    )])
    .unwrap();
    let items = at(
        "src/mod.pdx",
        "probe: test = { bonus = { | } }",
        rules.into(),
    );
    assert_eq!(
        items.into_iter().map(|item| item.label).collect::<Vec<_>>(),
        ["both", "local"]
    );
}

#[test]
fn links_require_a_block_and_resolve_the_entire_chain() {
    let scalar =
        suggestions("country_event = { id = a.1 immediate = { |set_country_flag = flag } }");
    assert!(!scalar.contains_key("capital_scope"));
    assert!(scalar.contains_key("set_country_flag"));
    let block = suggestions("country_event = { id = a.1 immediate = { |capital_scope = {} } }");
    assert!(block.contains_key("capital_scope"));

    let source = "ship_event = { id = a.1 from = system fromfrom = country immediate = { remove_communications = from.fr|om } }";
    let items = suggestions(source);
    assert!(items.contains_key("from"));
    let invalid = source.replace("from.fr|om", "capital_scope.ow|ner");
    assert!(suggestions(&invalid).is_empty());
}

#[test]
fn scope_arguments_follow_the_insertion_context() {
    let items = suggestions(
        r#"
        scripted_effect visit<country>(HOME: scope<colony>) {
            capital_scope = { $HOME$ = { log = "here" } }
        }
        country_event = { id = a.1 immediate = { visit = { HOME = | } } }
    "#,
    );
    assert!(items.contains_key("this"));
    assert!(!items.contains_key("capital_scope"));
}

#[test]
fn computed_commands_respect_scope_requirements() {
    let rules = Arc::new(
        Rules::load(&[(
            "test.cwt",
            r#"
        types = { type[test] = { path = game/common/test } }
        enums = { enum[commands] = { local_command } }
        ## scopes = country
        alias[effect:enum[commands]] = bool
        test = {
            ## push_scope = country
            home = { alias_name[effect] = alias_match_left[effect] }
            ## push_scope = ship
            away = { alias_name[effect] = alias_match_left[effect] }
        }
    "#,
        )])
        .unwrap(),
    );
    for (field, expected) in [("home", true), ("away", false)] {
        let source = format!("probe: test = {{ {field} = {{ | }} }}");
        let items = at("src/mod.pdx", &source, rules.clone());
        assert_eq!(
            items.iter().any(|item| item.label == "local_command"),
            expected
        );
    }
}

#[test]
fn augmented_declaration_slots() {
    let offers = |text| at("src/mod.pdx", text, pdx_rules::bundled());
    for text in [
        "|",
        "scripted_tr|",
        "|module = resonance",
        "module = example\n|",
        "scripted_tr|igger ready() {}",
    ] {
        let items = offers(text);
        for word in [
            "scripted_trigger",
            "scripted_effect",
            "country_event",
            "module",
            "namespace",
            "country_flag",
            "event_target",
        ] {
            assert!(items.iter().any(|i| i.label == word), "{text}: {word}");
        }
    }
    for text in [
        "tech_a:|",
        "tech_a: |",
        "tech_a: te|ch",
        "tech_a: te|ch = {}",
        "tech_a: | = {}",
        "tech_a: te|ch =",
        "tech_a:| = {}",
    ] {
        let items = offers(text);
        let tech = items
            .iter()
            .find(|i| i.label == "technology")
            .unwrap_or_else(|| panic!("{text}"));
        assert_eq!(
            &text.replace('|', "")[tech.range.clone()],
            if text.contains("te|ch") { "tech" } else { "" }
        );
        assert!(!items.iter().any(|i| i.label == "event"), "{text}");
    }
    for (text, name) in [
        ("scripted_trigger ready<co|untry>() {}", "country"),
        (
            "scripted_effect test(FLAG: cou|ntry_flag) {}",
            "country_flag",
        ),
        ("scripted_effect test(FLAG: |) {}", "int"),
    ] {
        assert!(offers(text).iter().any(|i| i.label == name), "{text}");
    }
    for text in [
        "# foo: |",
        "a: technology = { cost = | }",
        "x = \"foo: |\"",
        "x = { foo: | }",
        "country_event = { immediate = { | } }",
    ] {
        assert!(
            !offers(text)
                .iter()
                .any(|i| i.label == "technology" || i.label == "scripted_effect"),
            "{text}"
        );
    }
    assert!(
        at(
            "common/technology/test.txt",
            "tech_a: |",
            pdx_rules::bundled()
        )
        .is_empty()
    );
}

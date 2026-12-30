use pdx_analysis::{Database, File, Project, hover};
use pdx_rules::Rules;
use std::sync::Arc;

fn explain(source: &str, token: &str, rules: Arc<Rules>) -> Option<String> {
    let db = Database::default();
    let file = File::new(&db, "src/mod.pdx".into(), source.into());
    let project = Project::new(&db, file.path(&db).clone(), vec![file], rules);
    let result = hover(&db, project, file, source.rfind(token).unwrap(), |_, _| {
        None
    })?;
    assert_eq!(&source[result.range], token);
    Some(result.text)
}

#[test]
fn only_the_selected_rule_can_supply_documentation() {
    let rules = Arc::new(
        Rules::load(&[(
            "test.cwt",
            r#"
        types = { type[test] = { path = game/common/test } }
        test = {
            ### A Boolean
            ## cardinality = 0..1
            choice = bool
            ### A block
            choice = { nested = int }
            ### First interpretation
            uncertain = bool
            ### Second interpretation
            uncertain = bool
        }
    "#,
        )])
        .unwrap(),
    );
    let source = "a: test = { choice = { nested = 5 } uncertain = yes }";
    let at = |token| explain(source, token, rules.clone());
    let choice = at("choice").unwrap();
    assert!(choice.contains("A block"));
    assert!(!choice.contains("A Boolean"));
    assert!(at("uncertain").is_none());
    assert_eq!(
        at("nested").unwrap(),
        "nested (field)\nValue: int\nCurrent scope: unknown"
    );
    assert!(explain("a: test = { # choice = no\n }", "choice", rules).is_none());
}

#[test]
fn unknown_and_multiple_scopes_stay_uncertain() {
    for (contract, current) in [
        ("", "unknown"),
        ("<country | planet>", "one of country | planet"),
    ] {
        let source = format!("scripted_effect caller{contract}() {{ set_country_flag = test }}");
        let message = explain(&source, "set_country_flag", pdx_rules::bundled()).unwrap();
        assert!(
            message.contains(&format!("Current scope: {current}")),
            "{message}"
        );
        assert!(message.contains("Required scope (this): country"));
    }
}

#[test]
fn pinned_translations_share_the_key_with_handwritten_languages() {
    let db = Database::default();
    let source = r#"country_event = { id = echo.2 option = {
        name = { key = echo.2.reply english = "Say the words." french = "Prononcez ces mots." }
    } }"#;
    let file = File::new(&db, "src/mod.pdx".into(), source.into());
    let other = File::new(
        &db,
        "localisation/test_l_german.yml".into(),
        "\u{feff}l_german:\n echo.2.reply:0 \"Antwort\"".into(),
    );
    let project = Project::new(
        &db,
        file.path(&db).clone(),
        vec![file, other],
        pdx_rules::bundled(),
    );
    let result = hover(&db, project, file, source.find("reply").unwrap(), |_, _| {
        None
    })
    .unwrap();
    assert_eq!(&source[result.range], "echo.2.reply");
    assert_eq!(
        result.text,
        "echo.2.reply (localization key)\nl_english (ordinary): Say the words.\nl_french (ordinary): Prononcez ces mots.\nl_german (ordinary): Antwort"
    );
}

#[test]
fn duplicate_pins_do_not_choose_the_first_option() {
    let source = r#"country_event = { id = echo.2
        option = { name = { key = echo.2.reply english = "One" } }
        option = { name = { key = echo.2.reply english = "Two" } }
    }"#;
    let result = explain(source, "echo.2.reply", pdx_rules::bundled()).unwrap();
    assert_eq!(result, "echo.2.reply (localization key)");
}

#[test]
fn links_and_call_arguments_show_their_scope_context() {
    let source = r#"
        scripted_effect visit<country>(HOME: scope<planet>) { }
        country_event = { id = test.1 immediate = {
            visit = { HOME = capital_scope }
            capital_scope = { }
        } }
    "#;
    let link = explain(source, "capital_scope", pdx_rules::bundled()).unwrap();
    assert!(link.contains("Current scope: country"), "{link}");
    assert!(link.contains("Resulting scope: colony"), "{link}");
    let argument = explain(source, "HOME", pdx_rules::bundled()).unwrap();
    assert!(
        argument.contains("HOME: scope (planet) (required)"),
        "{argument}"
    );
}

#[test]
fn quoted_keys_and_chained_links_use_the_checkers_context() {
    let source = r#"planet_event = { id = test.1
        trigger = { "is_ai" = yes intel_level = invalid_level }
        immediate = { root.capital_scope = {} }
    }"#;
    let at = |token| explain(source, token, pdx_rules::bundled());
    assert!(at("is_ai").unwrap().contains("is_ai (trigger)"));
    assert!(at("intel_level").is_none());
    let link = at("root.capital_scope").unwrap();
    assert!(link.contains("Required scope (this): country"), "{link}");
    assert!(link.contains("Scope mismatch"), "{link}");
}

#[test]
fn scope_hints_keep_only_definite_block_scopes() {
    let rules = Rules::load(&[(
        "test.cwt",
        r#"
        types = { type[test] = { path = game/common/test } }
        test = {
            ## push_scope = planet
            home = { enabled = bool }
            color = colour_field
            ## push_scope = country
            color = { int }
            ## push_scope = country
            ambiguous = { enabled = bool }
            ## push_scope = ship
            ambiguous = { enabled = bool }
            ## push_scope = country
            agreed = { enabled = bool }
            ## push_scope = country
            agreed = { enabled = bool }
        }
        "#,
    )])
    .unwrap();
    let source = "a: test = {
        home = { enabled = yes }
        color = rgb { 1 2 3 }
        ambiguous = { enabled = yes }
        agreed = { enabled = yes }
    }";
    let db = Database::default();
    let file = File::new(&db, "src/mod.pdx".into(), source.into());
    let project = Project::new(&db, file.path(&db).clone(), vec![file], Arc::new(rules));
    let hints = pdx_analysis::scope_hints(&db, project, file);
    let expected = [("home = {", "planet"), ("agreed = {", "country")];
    assert_eq!(hints.len(), expected.len(), "{hints:?}");
    for (hint, (block, scope)) in hints.iter().zip(expected) {
        assert_eq!(hint.offset, source.find(block).unwrap() + block.len());
        assert_eq!(hint.label, scope);
    }
}

#[test]
fn scope_hints_include_repeated_links_to_the_same_type() {
    let source = "country_event = { id = test.1 immediate = { overlord = { overlord = { } } } }";
    let db = Database::default();
    let file = File::new(&db, "src/mod.pdx".into(), source.into());
    let project = Project::new(
        &db,
        file.path(&db).clone(),
        vec![file],
        pdx_rules::bundled(),
    );
    let hints = pdx_analysis::scope_hints(&db, project, file);
    let offsets: Vec<_> = source
        .match_indices("overlord = {")
        .map(|(i, key)| i + key.len())
        .collect();
    assert_eq!(hints.iter().map(|h| h.offset).collect::<Vec<_>>(), offsets);
    assert!(hints.iter().all(|hint| hint.label == "country"));
}

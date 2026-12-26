use pdx_analysis::{
    Argument, Code, Database, File, Project, Setter, Severity, diagnostics, facts,
    known_event_from_count,
};

fn events(db: &Database, text: &str) -> File {
    File::new(db, "events/test.txt".into(), text.into())
}

fn actions(db: &Database, text: &str) -> File {
    File::new(db, "common/on_actions/test.txt".into(), text.into())
}

fn project(db: &Database, files: Vec<File>) -> Project {
    Project::new(db, "events/test.txt".into(), files, pdx_rules::bundled())
}

#[test]
fn declared_actions_check_bare_and_weighted_ids_against_library_kinds() {
    let db = Database::default();
    let library = |event| facts(&db, project(&db, vec![events(&db, event)])).into();
    let source = r#"
        on_game_start_country = {
            events = { probe.1 probe.2 }
            random_events = { 50 = 0 1 = probe.1 2 = probe.3 3 = probe.4 }
        }
        custom = { events = { probe.2 } }
    "#;
    let p = Project::builder(
        "events/test.txt".into(),
        vec![
            actions(&db, source),
            events(
                &db,
                "country_event = { id = probe.1 is_triggered_only = yes hide_window = yes }",
            ),
        ],
        pdx_rules::bundled(),
    )
    .vanilla(Some(library(
        "planet_event = { id = probe.2 hide_window = yes }",
    )))
    .dependencies(vec![(
        "dep".into(),
        library(
            r#"
            observer_event = { id = probe.3 hide_window = yes }
            ship_event = { id = probe.4 hide_window = yes }
        "#,
        ),
    )])
    .new(&db);
    let errors = diagnostics(&db, p);
    assert_eq!(errors.len(), 2, "{errors:?}");
    for (error, (id, kind)) in errors
        .iter()
        .zip([("probe.2", "planet"), ("probe.4", "ship")])
    {
        assert_eq!(error.code, Code::ScopeMismatch);
        assert_eq!(error.severity, Severity::Error);
        assert_eq!(&source[error.location.range.clone()], id);
        assert_eq!(
            error.arguments,
            [
                Argument::Id(id.into()),
                Argument::ExpectedKind("country".into()),
                Argument::ActualKind(kind.into())
            ]
        );
        assert!(error.scope_source.is_some());
    }
    assert_eq!(known_event_from_count(&db, p), 0);
}

#[test]
fn caller_edits_recheck_all_types_and_unknown_callers_suppress_only_from() {
    let mut db = Database::default();
    let source = r#"
        ship_event = { id = probe.1 hide_window = yes is_triggered_only = yes
            immediate = { hidden_effect = { ship_event = { id = probe.2 } } }
        }
        ship_event = { id = probe.2 hide_window = yes is_triggered_only = yes
            immediate = {
                from = { set_country_flag = a }
                from.capital_scope = {}
                root = { set_country_flag = b }
            }
        }
        ship_event = { id = probe.3 hide_window = yes is_triggered_only = yes
            immediate = { from = { set_country_flag = c } }
        }
    "#;
    let action = actions(&db, "");
    let p = project(&db, vec![events(&db, source), action]);
    for (text, expected) in [
        ("", 3),
        ("on_ship_surveyed = { random_events = { 1 = probe.2 } }", 3),
        ("custom = { events = { probe.2 } }", 1),
        ("", 3),
    ] {
        action.set_text(&mut db).to(text.into());
        let errors = diagnostics(&db, p);
        assert_eq!(errors.len(), expected, "{errors:?}");
        assert_eq!(known_event_from_count(&db, p), usize::from(expected == 3));
        for error in errors {
            assert_eq!(error.code, Code::ScopeMismatch);
            assert_eq!(
                error.arguments.last(),
                Some(&Argument::ScopeType("ship".into()))
            );
        }
        if expected == 3 {
            assert_eq!(
                &source[errors[1].location.range.clone()],
                "from.capital_scope"
            );
        }
    }
}

#[test]
fn nested_event_calls_pass_the_callers_root_and_shift_the_other_slots() {
    let db = Database::default();
    let source = r#"
        country_event = { id = probe.1 hide_window = yes is_triggered_only = yes
            immediate = { capital_scope = { colony_event = { id = probe.2 } } }
        }
        colony_event = { id = probe.2 hide_window = yes is_triggered_only = yes
            immediate = {
                from = { set_country_flag = a set_planet_flag = wrong }
                fromfrom = { set_country_flag = b }
                from.from.from = { set_country_flag = c }
                fromfromfromfrom = { set_country_flag = d }
                fromfrom = { country_event = { id = probe.3 scopes = { fromfrom = root } } }
            }
        }
        country_event = { id = probe.3 hide_window = yes is_triggered_only = yes
            immediate = {
                from = { set_country_flag = e }
                fromfrom = { set_country_flag = f }
                fromfromfromfrom = { set_country_flag = g }
            }
        }
    "#;
    let p = project(
        &db,
        vec![
            events(&db, source),
            actions(&db, "on_colony_attackers_win = { events = { probe.1 } }"),
        ],
    );
    let errors = diagnostics(&db, p);
    assert_eq!(known_event_from_count(&db, p), 3, "{errors:?}");
    assert_eq!(errors.len(), 5, "{errors:?}");
    assert_eq!(&source[errors[0].location.range.clone()], "set_planet_flag");
    for (error, ty) in errors
        .iter()
        .zip(["country", "planet", "colony", "colony", "planet"])
    {
        assert_eq!(error.code, Code::ScopeMismatch);
        assert_eq!(
            error.arguments.last(),
            Some(&Argument::ScopeType(ty.into()))
        );
    }
}

#[test]
fn recursive_forwarding_needs_an_external_input() {
    let mut db = Database::default();
    let source = r#"
        ship_event = { id = probe.1 hide_window = yes is_triggered_only = yes
            immediate = { ship_event = { id = probe.2 } }
        }
        ship_event = { id = probe.2 hide_window = yes is_triggered_only = yes
            immediate = { from = { set_country_flag = a } }
        }
        ship_event = { id = probe.3 hide_window = yes is_triggered_only = yes
            immediate = { from = {
                ship_event = { id = probe.3 scopes = { from = this } }
                ship_event = { id = probe.2 scopes = { from = this } }
            } }
        }
    "#;
    let file = events(&db, source);
    let p = project(&db, vec![file]);
    assert_eq!(known_event_from_count(&db, p), 0);
    assert!(diagnostics(&db, p).is_empty());
    file.set_text(&mut db)
        .to(source.replacen("id = probe.2", "id = probe.3", 1).into());
    assert_eq!(known_event_from_count(&db, p), 2);
    let errors = diagnostics(&db, p);
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(
        errors[0].arguments.last(),
        Some(&Argument::ScopeType("ship".into()))
    );
}

#[test]
fn a_link_only_passes_its_output_to_reachable_callers() {
    let mut db = Database::default();
    let source = r#"
        ship_event = { id = probe.1 hide_window = yes is_triggered_only = yes
            immediate = { ship_event = { id = probe.2 } }
        }
        ship_event = { id = probe.2 hide_window = yes is_triggered_only = yes
            immediate = { from.capital_scope = {
                set_country_flag = a
                colony_event = { id = probe.3 scopes = { from = this } }
            } }
        }
        colony_event = { id = probe.3 hide_window = yes is_triggered_only = yes
            immediate = { from = { set_country_flag = b } }
        }
    "#;
    let action = actions(&db, "");
    let p = project(&db, vec![events(&db, source), action]);
    let errors = diagnostics(&db, p);
    assert_eq!(known_event_from_count(&db, p), 1);
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(
        &source[errors[0].location.range.clone()],
        "from.capital_scope"
    );
    action
        .set_text(&mut db)
        .to("on_ship_surveyed = { events = { probe.2 } }".into());
    let errors = diagnostics(&db, p);
    assert_eq!(known_event_from_count(&db, p), 2);
    assert_eq!(errors.len(), 3, "{errors:?}");
    for (error, ty) in errors.iter().zip(["ship", "colony", "colony"]) {
        assert_eq!(
            error.arguments.last(),
            Some(&Argument::ScopeType(ty.into()))
        );
    }
}

#[test]
fn a_decision_still_passes_the_current_scope() {
    let db = Database::default();
    let decision = File::new(
        &db,
        "common/decisions/test.txt".into(),
        "probe = { effect = { owner = { country_event = { id = probe.1 } } } }".into(),
    );
    let source = r#"
        country_event = { id = probe.1 hide_window = yes is_triggered_only = yes
            immediate = { from = { set_country_flag = ok set_planet_flag = wrong } }
        }
    "#;
    let p = project(&db, vec![decision, events(&db, source)]);
    let errors = diagnostics(&db, p);
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(&source[errors[0].location.range.clone()], "set_planet_flag");
    assert_eq!(
        errors[0].arguments.last(),
        Some(&Argument::ScopeType("country".into()))
    );
}

#[test]
fn on_actions_require_an_event_that_accepts_every_possible_target() {
    let db = Database::default();
    let declarations = r#"
        event = { id = probe.1 hide_window = yes is_triggered_only = yes }
        carrier_event = { id = probe.2 hide_window = yes is_triggered_only = yes }
        planet_event = { id = probe.3 hide_window = yes is_triggered_only = yes }
        colony_event = { id = probe.4 hide_window = yes is_triggered_only = yes }
        ship_event = { id = probe.5 hide_window = yes is_triggered_only = yes }
        country_event = { id = probe.6 hide_window = yes is_triggered_only = yes }
        starbase_event = { id = probe.7 hide_window = yes is_triggered_only = yes }
    "#;
    let source = r#"
        on_planet_bombarded = { events = { probe.1 probe.2 probe.3 probe.4 } }
        on_entering_system = { random_events = { 1 = probe.2 2 = probe.3 3 = probe.5 } }
        on_pop_purged = { events = { probe.2 probe.3 probe.4 probe.5 } }
        on_colony_destroyed = { events = { probe.2 probe.3 } }
        on_waystation_lost = { events = { probe.7 probe.6 } }
        on_galaxy_map_during_tutorial = { events = { probe.6 probe.2 } }
        on_game_start = { events = { probe.1 probe.6 } }
    "#;
    let p = project(&db, vec![events(&db, declarations), actions(&db, source)]);
    let mut errors: Vec<_> = diagnostics(&db, p).iter().collect();
    errors.sort_by_key(|error| error.location.range.start);
    let expected = [
        ("probe.4", "planet", "colony"),
        ("probe.3", "ship", "planet"),
        ("probe.3", "colony", "planet"),
        ("probe.5", "colony", "ship"),
        ("probe.3", "carrier", "planet"),
        ("probe.6", "starbase", "country"),
        ("probe.2", "country", "carrier"),
        ("probe.6", "scopeless", "country"),
    ];
    assert_eq!(errors.len(), expected.len(), "{errors:?}");
    for (error, (id, supplied, found)) in errors.iter().zip(expected) {
        assert_eq!(error.code, Code::ScopeMismatch);
        assert_eq!(&source[error.location.range.clone()], id);
        assert_eq!(
            error.arguments,
            [
                Argument::Id(id.into()),
                Argument::ExpectedKind(supplied.into()),
                Argument::ActualKind(found.into()),
            ]
        );
    }
}

#[test]
fn rebels_supply_a_country_target_and_a_colony_from() {
    let db = Database::default();
    let declarations = r#"
        country_event = { id = probe.1 hide_window = yes is_triggered_only = yes
            immediate = { from = { set_country_flag = a } }
        }
    "#;
    let action = actions(&db, "on_rebels_take_planet = { events = { probe.1 } }");
    let p = project(&db, vec![events(&db, declarations), action]);
    let errors = diagnostics(&db, p);
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(errors[0].code, Code::ScopeMismatch);
    assert_eq!(
        errors[0].arguments.last(),
        Some(&Argument::ScopeType("colony".into()))
    );
}

#[test]
fn saved_target_facts_include_inferred_event_inputs() {
    let db = Database::default();
    let source = r#"
        country_event = { id = probe.1 hide_window = yes is_triggered_only = yes
            immediate = { capital_scope = { colony_event = { id = probe.2 } } }
        }
        colony_event = { id = probe.2 hide_window = yes is_triggered_only = yes
            immediate = { from = { save_event_target_as = caller } }
        }
    "#;
    let p = project(&db, vec![events(&db, source)]);
    assert_eq!(
        facts(&db, p).event_targets["caller"][0].scope,
        pdx_analysis::scope::ScopeType::single("country")
    );
}

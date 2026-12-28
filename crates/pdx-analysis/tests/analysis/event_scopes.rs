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

fn module(db: &Database, source: &str, mut files: Vec<File>) -> Project {
    files.push(File::new(db, "src/mod.pdx".into(), source.into()));
    Project::new(db, "src/mod.pdx".into(), files, pdx_rules::bundled())
}

#[test]
fn a_bad_fire_reports_both_errors_and_does_not_change_the_body_scope() {
    let db = Database::default();
    let source = r#"
        ship_event = {
            id = resonance.1 from = system is_triggered_only = yes hide_window = yes
            trigger = { from = { is_inside_nebula = yes } }
            immediate = { from = { set_star_flag = seen } }
        }
        country_event = {
            id = resonance.2 is_triggered_only = yes hide_window = yes
            immediate = { capital_scope = { ship_event = { id = resonance.1 } } }
        }
    "#;
    let p = module(&db, source, vec![]);
    let errors = diagnostics(&db, p);
    assert_eq!(errors.len(), 2, "{errors:?}");
    let command = errors
        .iter()
        .find(|d| d.code == Code::ScopeMismatch)
        .unwrap();
    assert_eq!(&source[command.location.range.clone()], "ship_event");
    let error = errors
        .iter()
        .find(|d| d.code == Code::EventScopeMismatch)
        .unwrap();
    assert_eq!(error.severity, Severity::Error);
    assert_eq!(
        error.location.range.start,
        source.rfind("resonance.1").unwrap()
    );
    assert_eq!(error.related.len(), 1);
    assert_eq!(&source[error.related[0].range.clone()], "from = system");
    assert_eq!(
        error.arguments,
        [
            Argument::Id("resonance.1".into()),
            Argument::FieldName("FROM".into()),
            Argument::ExpectedForm("system".into()),
            Argument::ScopeType("country".into()),
        ]
    );
}

#[test]
fn on_actions_check_each_id_and_unknown_slots_do_not_mask_other_slots() {
    let db = Database::default();
    let source = r#"
        ship_event: event = { id = probe.1 from = system is_triggered_only = yes hide_window = yes }
        ship_event = { id = probe.2 fromfrom = country is_triggered_only = yes hide_window = yes }
    "#;
    let list = r#"
        on_entering_system = { events = { probe.1 probe.2 } }
        on_survey_planet = { events = { probe.1 probe.2 } random_events = { 1 = probe.1 2 = 0 } }
        custom = { events = { probe.1 probe.2 } }
    "#;
    let p = module(&db, source, vec![actions(&db, list)]);
    let errors = diagnostics(&db, p);
    assert_eq!(errors.len(), 2, "{errors:?}");
    for error in errors {
        assert_eq!(error.code, Code::EventScopeMismatch);
        assert_eq!(&list[error.location.range.clone()], "probe.1");
        assert!(error.location.range.start > list.find("on_survey_planet").unwrap());
        assert_eq!(
            error.arguments.last(),
            Some(&Argument::ScopeType("planet".into()))
        );
        assert_eq!(error.related[0].path.to_str(), Some("src/mod.pdx"));
    }
}

#[test]
fn sparse_contracts_use_overrides_and_keep_inferred_slots() {
    let db = Database::default();
    let source = r#"
        ship_event = { id = probe.1 fromfrom = country is_triggered_only = yes hide_window = yes
            immediate = {
                from = { set_ship_flag = seen }
                fromfrom = { set_country_flag = seen }
            }
        }
        ship_event = { id = probe.2 from = system fromfrom = country is_triggered_only = yes hide_window = yes }
    "#;
    let caller = r#"
        ship_event = { id = probe.3 hide_window = yes is_triggered_only = yes
            immediate = {
                ship_event = { id = probe.1 scopes = { fromfrom = root } }
                ship_event = { id = probe.2 scopes = { from = solar_system } }
                ship_event = { id = probe.2 scopes = { from = from fromfrom = root } }
            }
        }
    "#;
    let p = module(&db, source, vec![events(&db, caller)]);
    let errors = diagnostics(&db, p);
    assert_eq!(errors.len(), 2, "{errors:?}");
    for error in errors {
        assert_eq!(error.code, Code::EventScopeMismatch);
        assert_eq!(error.arguments[1], Argument::FieldName("FROMFROM".into()));
        assert_eq!(error.arguments[3], Argument::ScopeType("ship".into()));
    }
}

#[test]
fn declared_slots_flow_to_other_events_even_without_a_visible_caller() {
    let db = Database::default();
    let source = r#"
        ship_event = { id = probe.1 from = country is_triggered_only = yes hide_window = yes
            immediate = { ship_event = { id = probe.2 } ship_event = { id = probe.3 } }
        }
        ship_event = { id = probe.2 fromfrom = system is_triggered_only = yes hide_window = yes }
        ship_event = { id = probe.3 is_triggered_only = yes hide_window = yes
            immediate = { fromfrom = { set_star_flag = wrong } }
        }
    "#;
    let errors = diagnostics(&db, module(&db, source, vec![]));
    assert_eq!(errors.len(), 2, "{errors:?}");
    assert_eq!(errors[0].code, Code::EventScopeMismatch);
    assert_eq!(errors[1].code, Code::ScopeMismatch);
    for error in errors {
        assert_eq!(
            error.arguments.last(),
            Some(&Argument::ScopeType("country".into()))
        );
    }
}

#[test]
fn declarations_are_local_to_modules_and_are_not_exported_to_consumers() {
    let db = Database::default();
    let source =
        "ship_event = { id = probe.1 from = system hide_window = yes is_triggered_only = yes }";
    let plain = project(&db, vec![events(&db, source)]);
    assert!(
        diagnostics(&db, plain)
            .iter()
            .any(|d| d.code == Code::UnknownField)
    );
    let library = facts(&db, module(&db, source, vec![]));
    let consumer = Project::builder(
        "events/test.txt".into(),
        vec![events(
            &db,
            r#"
        ship_event = { id = probe.2 hide_window = yes is_triggered_only = yes
            immediate = { ship_event = { id = probe.1 } }
        }
    "#,
        )],
        pdx_rules::bundled(),
    )
    .dependencies(vec![("dep".into(), library.into())])
    .new(&db);
    assert!(diagnostics(&db, consumer).is_empty());
}

#[test]
fn changing_a_contract_rechecks_inferred_inputs_in_another_file() {
    let mut db = Database::default();
    let caller = events(
        &db,
        r#"
        ship_event = { id = probe.1 is_triggered_only = yes hide_window = yes
            immediate = { ship_event = { id = probe.2 scopes = { from = from } } }
        }
    "#,
    );
    let declaration = File::new(&db, "src/mod.pdx".into(), "".into());
    let p = Project::new(
        &db,
        "src/mod.pdx".into(),
        vec![
            declaration,
            caller,
            actions(&db, "on_entering_system = { events = { probe.1 } }"),
        ],
        pdx_rules::bundled(),
    );
    for (fields, expected) in [
        ("from = system", None),
        ("from = planet", Some(Code::EventScopeMismatch)),
        ("from = galactic_object", None),
        ("from = system FROM = planet", Some(Code::DuplicateField)),
        ("from = typo", Some(Code::InvalidValue)),
        ("", None),
    ] {
        declaration.set_text(&mut db).to(format!(
            "ship_event = {{ id = probe.2 {fields} hide_window = yes is_triggered_only = yes }}"
        )
        .into());
        let errors = diagnostics(&db, p);
        assert_eq!(
            errors.iter().map(|d| d.code).collect::<Vec<_>>(),
            expected.into_iter().collect::<Vec<_>>(),
            "{fields}: {errors:?}"
        );
    }
}

#[test]
fn overrides_use_the_reaching_saved_target_type() {
    let db = Database::default();
    let source = r#"
        ship_event = { id = probe.1 from = system is_triggered_only = yes hide_window = yes }
        ship_event = { id = probe.2 is_triggered_only = yes hide_window = yes
            immediate = {
                solar_system = { save_event_target_as = place }
                save_event_target_as = vessel
                ship_event = { id = probe.1 scopes = { from = event_target:place } }
                ship_event = { id = probe.1 scopes = { from = event_target:vessel } }
            }
        }
    "#;
    let errors = diagnostics(&db, module(&db, source, vec![]));
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(errors[0].code, Code::EventScopeMismatch);
    assert_eq!(
        errors[0].location.range.start,
        source.rfind("probe.1").unwrap()
    );
}

#[test]
fn scripted_fires_use_the_calling_event_root_unless_overridden() {
    let mut db = Database::default();
    let source = r#"
        country_event = { id = probe.1 hide_window = yes is_triggered_only = yes
            immediate = { send_probe = yes }
        }
        ship_event = { id = probe.2 from = country hide_window = yes is_triggered_only = yes }
        ship_event = { id = probe.3 from = ship hide_window = yes is_triggered_only = yes }
    "#;
    let effect = File::new(&db, "common/scripted_effects/test.txt".into(), "".into());
    let p = module(&db, source, vec![effect]);
    for (id, overrides, rejected) in [
        ("probe.2", "", None),
        ("probe.3", "", Some("country")),
        ("probe.2", "scopes = { from = this }", Some("ship")),
        ("probe.3", "scopes = { from = this }", None),
    ] {
        effect.set_text(&mut db).to(format!(
            "send_probe = {{ random_owned_ship = {{ ship_event = {{ id = {id} {overrides} }} }} }}"
        )
        .into());
        let errors = diagnostics(&db, p);
        assert_eq!(
            errors.len(),
            usize::from(rejected.is_some()),
            "{id} {overrides}: {errors:?}"
        );
        if let Some(ty) = rejected {
            assert_eq!(errors[0].code, Code::EventScopeMismatch);
            assert_eq!(
                errors[0].arguments.last(),
                Some(&Argument::ScopeType(ty.into()))
            );
        }
    }
}

#[test]
fn scripted_fires_resolve_caller_dependent_overrides_in_each_slot() {
    let mut db = Database::default();
    let source = r#"
        country_event = { id = probe.1 hide_window = yes is_triggered_only = yes
            immediate = { send_probe = yes }
        }
        country_event = { id = probe.2 fromfrom = system hide_window = yes is_triggered_only = yes }
        country_event = { id = probe.3 hide_window = yes is_triggered_only = yes
            from = system fromfrom = system fromfromfrom = country fromfromfromfrom = ship
        }
    "#;
    let effect = File::new(&db, "common/scripted_effects/test.txt".into(), "".into());
    let p = module(&db, source, vec![effect]);
    for (id, overrides, expected) in [
        ("probe.2", "fromfrom = root", &["FROMFROM"][..]),
        ("probe.2", "fromfrom = solar_system", &[]),
        (
            "probe.3",
            "from = root fromfrom = from fromfromfrom = this fromfromfromfrom = root",
            &["FROM", "FROMFROMFROMFROM"],
        ),
        (
            "probe.3",
            "from = solar_system fromfromfrom = root.solar_system",
            &["FROMFROMFROM"],
        ),
    ] {
        let script = format!(
            "send_probe = {{ country_event = {{ id = {id} scopes = {{ {overrides} }} }} }}"
        );
        effect.set_text(&mut db).to(script.clone().into());
        let errors = diagnostics(&db, p);
        assert_eq!(errors.len(), expected.len(), "{overrides}: {errors:?}");
        for (error, slot) in errors.iter().zip(expected) {
            assert_eq!(error.code, Code::EventScopeMismatch);
            assert_eq!(error.arguments[1], Argument::FieldName((*slot).into()));
            assert_eq!(&script[error.location.range.clone()], id);
            assert_eq!(error.related[0].path.to_str(), Some("src/mod.pdx"));
            let declaration = &source[error.related[0].range.clone()];
            assert!(declaration.starts_with(&format!("{} = ", slot.to_ascii_lowercase())));
        }
    }
}

#[test]
fn scripted_fires_shift_incoming_slots_and_merge_known_callers_by_depth() {
    let db = Database::default();
    let source = r#"
        country_event = { id = probe.1 from = system fromfrom = ship hide_window = yes is_triggered_only = yes
            immediate = { send_probe = yes }
        }
        country_event = { id = probe.2 from = country fromfromfrom = planet hide_window = yes is_triggered_only = yes
            immediate = { send_probe = yes }
        }
        country_event = { id = probe.3 hide_window = yes is_triggered_only = yes
            fromfrom = system fromfromfrom = ship fromfromfromfrom = country
        }
    "#;
    let effect = File::new(
        &db,
        "common/scripted_effects/test.txt".into(),
        "send_probe = { country_event = { id = probe.3 } }".into(),
    );
    let errors = diagnostics(&db, module(&db, source, vec![effect]));
    assert_eq!(errors.len(), 2, "{errors:?}");
    for (error, (slot, ty)) in errors
        .iter()
        .zip([("FROMFROM", "country"), ("FROMFROMFROMFROM", "planet")])
    {
        assert_eq!(error.code, Code::EventScopeMismatch);
        assert_eq!(error.arguments[1], Argument::FieldName(slot.into()));
        assert_eq!(error.arguments[3], Argument::ScopeType(ty.into()));
    }
}

#[test]
fn saved_target_overrides_must_accept_each_reaching_type() {
    let db = Database::default();
    let source = r#"
        country_event = { id = probe.1 from = country is_triggered_only = yes hide_window = yes }
        country_event = { id = probe.2 is_triggered_only = yes hide_window = yes
            immediate = {
                if = { limit = { is_ai = yes } capital_scope = { save_event_target_as = target } }
                else = { save_event_target_as = target }
                country_event = { id = probe.1 scopes = { from = event_target:target } }
            }
        }
    "#;
    let errors = diagnostics(&db, module(&db, source, vec![]));
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(errors[0].code, Code::EventScopeMismatch);
    assert_eq!(
        errors[0].arguments.last(),
        Some(&Argument::ScopeType("colony".into()))
    );
}

#[test]
fn duplicate_event_ids_keep_their_own_declarations_and_make_calls_ambiguous() {
    let db = Database::default();
    let source = r#"
        ship_event = { id = probe.1 from = system hide_window = yes is_triggered_only = yes
            immediate = { from = { set_star_flag = seen } }
        }
        ship_event = { id = probe.1 from = country hide_window = yes is_triggered_only = yes
            immediate = { from = { set_country_flag = seen } }
        }
        ship_event = { id = probe.2 hide_window = yes is_triggered_only = yes
            immediate = { ship_event = { id = probe.1 } }
        }
    "#;
    let errors = diagnostics(&db, module(&db, source, vec![]));
    assert!(errors.is_empty(), "{errors:?}");
}

#[test]
fn module_hooks_check_native_lists_and_keep_unknown_keys_unmarked() {
    let db = Database::default();
    let source = r#"
        ship_event = { id = probe.1 from = planet fromfrom = ship is_triggered_only = yes hide_window = yes }
        country_event = { id = probe.2 is_triggered_only = yes hide_window = yes }
        on_entering_system = { events = { probe.1 probe.2 missing.1 } }
        on_survey_planet = { random_events = { 10 = probe.1 20 = missing.2 30 = 0 } }
        on_typo = { events = { probe.1 } }
    "#;
    let path = "src/mod.pdx";
    let file = File::new(&db, path.into(), source.into());
    let p = Project::builder(path.into(), vec![file], pdx_rules::bundled())
        .complete(true)
        .new(&db);
    let errors = diagnostics(&db, p);
    let mut found = errors
        .iter()
        .map(|e| (&source[e.location.range.clone()], e.code))
        .collect::<Vec<_>>();
    found.sort_by_key(|(text, _)| *text);
    assert_eq!(
        found,
        [
            ("missing.1", Code::UnknownReference),
            ("missing.2", Code::UnknownReference),
            ("on_typo", Code::MissingRegistryMarker),
            ("probe.1", Code::EventScopeMismatch),
            ("probe.1", Code::EventScopeMismatch),
            ("probe.2", Code::ScopeMismatch),
        ],
        "{errors:?}"
    );
    for error in errors.iter().filter(|e| e.code == Code::EventScopeMismatch) {
        assert!(error.location.range.start < source.find("on_survey_planet").unwrap());
    }
}

#[test]
fn module_hooks_accept_names_exported_by_vanilla_and_dependencies() {
    let db = Database::default();
    let library = |text| facts(&db, project(&db, vec![actions(&db, text)])).into();
    let file = File::new(
        &db,
        "src/mod.pdx".into(),
        "base_hook = {} dep_hook = {}".into(),
    );
    let p = Project::builder("src/mod.pdx".into(), vec![file], pdx_rules::bundled())
        .vanilla(Some(library("base_hook = {}")))
        .dependencies(vec![("dep".into(), library("dep_hook = {}"))])
        .new(&db);
    assert_eq!(diagnostics(&db, p).as_slice(), &[]);
}

#[test]
fn module_hooks_check_each_custom_recipient_and_override_at_the_call() {
    let db = Database::default();
    let source = r#"
        ship_event = { id = probe.1 from = system is_triggered_only = yes hide_window = yes }
        ship_event = { id = probe.2 fromfrom = country is_triggered_only = yes hide_window = yes }
        found: on_action = { events = { probe.1 } }
        found: on_action = { random_events = { 50 = probe.2 150 = 0 } }
    "#;
    let caller = r#"
        ship_event = { id = probe.3 is_triggered_only = yes hide_window = yes
            immediate = {
                fire_on_action = { on_action = found scopes = { from = solar_system fromfrom = owner } }
                fire_on_action = { on_action = found scopes = { from = from fromfrom = root } }
            }
        }
        planet_event = { id = probe.4 is_triggered_only = yes hide_window = yes
            immediate = { fire_on_action = { on_action = found } }
        }
    "#;
    let errors = diagnostics(&db, module(&db, source, vec![events(&db, caller)]));
    assert_eq!(errors.len(), 4, "{errors:?}");
    for error in errors {
        assert_eq!(error.severity, Severity::Error);
        assert_eq!(&caller[error.location.range.clone()], "found");
        assert_eq!(error.related.len(), 1);
        assert_eq!(error.related[0].path.to_str(), Some("src/mod.pdx"));
        let related = &source[error.related[0].range.clone()];
        if error.code == Code::ScopeMismatch {
            assert!(related.contains("ship_event"), "{error:?}");
        } else {
            assert_eq!(error.code, Code::EventScopeMismatch);
            assert!(related.starts_with("from"));
        }
        if related == "fromfrom = country" {
            assert_eq!(
                error.location.range.start,
                caller.match_indices("found").nth(1).unwrap().0
            );
        } else {
            assert_eq!(error.location.range.start, caller.rfind("found").unwrap());
        }
    }
}

#[test]
fn module_hooks_resolve_scripted_recipients_even_without_from_declarations() {
    let mut db = Database::default();
    let source = r#"
        country_event = { id = probe.1 hide_window = yes is_triggered_only = yes
            immediate = { capital_scope = { send_probe = yes } }
        }
        ship_event = { id = probe.2 hide_window = yes is_triggered_only = yes }
        colony_event = { id = probe.3 hide_window = yes is_triggered_only = yes from = country fromfrom = ship }
        found: on_action = { events = { probe.2 } }
        surveyed: on_action = { events = { probe.3 } }
    "#;
    let effect = File::new(&db, "common/scripted_effects/test.txt".into(), "".into());
    let p = module(&db, source, vec![effect]);
    for (id, overrides, code) in [
        ("found", "", Some(Code::ScopeMismatch)),
        ("surveyed", "", None),
        (
            "surveyed",
            "scopes = { fromfrom = this }",
            Some(Code::EventScopeMismatch),
        ),
    ] {
        let script =
            format!("send_probe = {{ fire_on_action = {{ on_action = {id} {overrides} }} }}");
        effect.set_text(&mut db).to(script.clone().into());
        let errors = diagnostics(&db, p);
        assert_eq!(errors.len(), usize::from(code.is_some()), "{errors:?}");
        if let Some(code) = code {
            assert_eq!(errors[0].code, code);
            assert_eq!(&script[errors[0].location.range.clone()], id);
            assert_eq!(errors[0].related[0].path.to_str(), Some("src/mod.pdx"));
        }
    }
}

#[test]
fn module_hooks_recheck_plain_contributions_and_resolve_variable_ids() {
    let mut db = Database::default();
    let source = r#"
        found: on_action = {}
        ship_event = { id = probe.1 hide_window = yes is_triggered_only = yes }
        planet_event = { id = probe.2 hide_window = yes is_triggered_only = yes
            immediate = { fire_on_action = { on_action = found } }
        }
    "#;
    let extra = actions(&db, "");
    let p = module(&db, source, vec![extra]);
    for (target, count) in [("probe.2", 0), ("probe.1", 1), ("probe.2", 0)] {
        extra.set_text(&mut db).to(format!(
            "@chosen = {target}\nfound = {{ random_events = {{ 5 = @chosen 15 = 0 }} }}"
        )
        .into());
        let errors = diagnostics(&db, p);
        assert_eq!(errors.len(), count, "{errors:?}");
        if let Some(error) = errors.first() {
            assert_eq!(error.code, Code::ScopeMismatch);
            assert_eq!(error.location.range.start, source.rfind("found").unwrap());
            assert!(source[error.related[0].range.clone()].contains("ship_event"));
        }
    }
}

#[test]
fn module_hooks_match_engine_templates_only_for_the_declared_subtype() {
    let db = Database::default();
    let mut library = pdx_analysis::Facts::default();
    let sizes = library.ids.entry("ship_size".into()).or_default();
    sizes.insert("outpost".into(), ["station".into()].into());
    sizes.insert("other".into(), Default::default());
    let source = r#"
        ship_event = { id = probe.1 from = ship hide_window = yes is_triggered_only = yes }
        on_building_outpost = { events = { probe.1 } }
        on_building_other = {}
    "#;
    let file = File::new(&db, "src/mod.pdx".into(), source.into());
    let p = Project::builder("src/mod.pdx".into(), vec![file], pdx_rules::bundled())
        .vanilla(Some(library.into()))
        .new(&db);
    let errors = diagnostics(&db, p);
    assert_eq!(errors.len(), 2, "{errors:?}");
    for error in errors {
        match error.code {
            Code::MissingRegistryMarker => {
                assert_eq!(&source[error.location.range.clone()], "on_building_other")
            }
            Code::EventScopeMismatch => {
                assert_eq!(error.arguments[3], Argument::ScopeType("planet".into()))
            }
            _ => panic!("{error:?}"),
        }
    }
}

#[test]
fn module_hooks_use_local_events_and_local_station_templates() {
    let db = Database::default();
    let library = facts(
        &db,
        project(
            &db,
            vec![events(
                &db,
                "country_event = { id = probe.1 hide_window = yes }",
            )],
        ),
    );
    let source = r#"
        ship_event = { id = probe.1 hide_window = yes is_triggered_only = yes }
        country_event = { id = probe.2 hide_window = yes is_triggered_only = yes
            immediate = { fire_on_action = { on_action = found } }
        }
        found: on_action = { events = { probe.1 } }
        on_building_my_station = { events = { probe.2 } }
    "#;
    let file = File::new(&db, "src/mod.pdx".into(), source.into());
    let station = File::new(
        &db,
        "common/ship_sizes/test.txt".into(),
        "my_station = { is_space_station = yes }".into(),
    );
    let p = Project::builder(
        "src/mod.pdx".into(),
        vec![file, station],
        pdx_rules::bundled(),
    )
    .vanilla(Some(library.into()))
    .new(&db);
    let errors = diagnostics(&db, p)
        .iter()
        .filter(|e| e.location.path == file.path(&db).as_path())
        .collect::<Vec<_>>();
    assert_eq!(errors.len(), 2, "{errors:?}");
    assert!(
        errors.iter().all(|error| error.code == Code::ScopeMismatch),
        "{errors:?}"
    );
}

#[test]
fn module_hooks_forward_incoming_slots_to_the_next_call() {
    let db = Database::default();
    let source = r#"
        first: on_action = { events = { probe.2 } }
        second: on_action = { events = { probe.3 } }
        country_event = { id = probe.1 hide_window = yes is_triggered_only = yes
            immediate = { fire_on_action = { on_action = first } }
        }
        country_event = { id = probe.2 hide_window = yes is_triggered_only = yes
            immediate = { fire_on_action = { on_action = second scopes = { from = from } } }
        }
        country_event = { id = probe.3 hide_window = yes is_triggered_only = yes from = system }
    "#;
    let errors = diagnostics(&db, module(&db, source, vec![]));
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(errors[0].code, Code::EventScopeMismatch);
    assert_eq!(
        errors[0].location.range.start,
        source.rfind("second").unwrap()
    );
}

#[test]
fn module_hooks_resolve_script_parameters_per_hook() {
    let db = Database::default();
    let source = r#"
        ship_event = { id = probe.1 hide_window = yes is_triggered_only = yes from = system }
        planet_event = { id = probe.2 hide_window = yes is_triggered_only = yes from = planet
            immediate = { notify = { HOOK = found } notify = { HOOK = landed } }
        }
        found: on_action = { events = { probe.1 } }
        landed: on_action = { events = { probe.2 } }
    "#;
    for (command, args) in [
        ("fire_on_action", ""),
        ("$COMMAND$", "COMMAND = fire_on_action "),
    ] {
        let script = format!(
            "notify = {{ {command} = {{ on_action = $HOOK$ scopes = {{ from = this }} }} }}"
        );
        let effect = File::new(
            &db,
            "common/scripted_effects/test.txt".into(),
            script.clone().into(),
        );
        let source = source.replace("HOOK =", &format!("{args}HOOK ="));
        let errors = diagnostics(&db, module(&db, &source, vec![effect]));
        assert_eq!(errors.len(), 2, "{script}: {errors:?}");
        for error in errors {
            assert_eq!(error.arguments[0], Argument::Id("probe.1".into()));
            assert_eq!(error.related.len(), 1);
            assert_eq!(error.location.path, *effect.path(&db));
        }
    }
}

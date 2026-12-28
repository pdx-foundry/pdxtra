//! Scope inference through conditional branches, switches and scope parameters.
use pdx_analysis::{
    Database, File, ParameterType, Project, Required, ScriptParameter, Setter, diagnostics, facts,
    scope::{ScopeSlot::*, ScopeType},
    script_signatures,
};

fn project(db: &Database, triggers: &str, effects: &str) -> Project {
    let files = [
        ("common/scripted_triggers/test.txt", triggers),
        ("common/scripted_effects/test.txt", effects),
    ]
    .map(|(path, text)| File::new(db, path.into(), text.into()));
    Project::new(db, "src/mod.pdx".into(), files.into(), pdx_rules::bundled())
}

fn either(a: &str, b: &str) -> ScopeType {
    ScopeType::Types([a.into(), b.into()].into())
}

#[test]
fn construction_uses_the_scope_selected_by_each_path() {
    let db = Database::default();
    let p = project(
        &db,
        r#"
        special_yard = { OR = { has_starbase_size = a has_starbase_size = b } }
        can_build = {
            if = {
                limit = { is_scope_type = megastructure }
                OR = { is_megastructure_type = x is_megastructure_type = y }
            }
            else_if = {
                limit = { special_yard = yes }
                custom_tooltip = { fail_text = m has_starbase_module = module }
            }
            else = {
                custom_tooltip = {
                    fail_text = h
                    is_scope_type = starbase
                    has_starbase_size >= large
                }
                custom_tooltip = {
                    fail_text = b
                    is_scope_type = starbase
                    has_starbase_building = yard
                }
            }
        }
        wrapper = { root = { can_build = yes } }
        narrow = { can_build = yes has_starbase_module = module }
    "#,
        "",
    );
    let triggers = &script_signatures(&db, p)["scripted_trigger"];
    let construction = either("megastructure", "starbase");
    assert_eq!(triggers["can_build"].scope(This), &construction);
    assert_eq!(triggers["wrapper"].scope(This), &ScopeType::Any);
    assert_eq!(triggers["wrapper"].scope(Root), &construction);
    assert_eq!(
        triggers["narrow"].scope(This),
        &ScopeType::single("starbase")
    );
}

#[test]
fn a_type_test_is_a_guard_only_where_it_controls_the_branch() {
    let db = Database::default();
    let p = project(
        &db,
        r#"
        predicate = { is_scope_type = country }
        unguarded = { if = { limit = { has_technology = x } always = yes } else = { always = no } }
        independent = { if = { limit = { is_scope_type = ship } has_ship_flag = x }
                        has_fleet_flag = y }
        unguarded_chain = { if = { limit = { always = yes } has_ship_flag = x }
                            else = { has_fleet_flag = y } }
        nested = { OR = {
            AND = { root = {
                if = { limit = { is_scope_type = ship } has_ship_flag = x }
                else = { has_fleet_flag = y }
            } has_technology = t }
            AND = { root = { has_fleet_flag = f } has_technology = u }
        } }
    "#,
        r#"
        apply = {
            IF = { limit = { is_scope_type = country } set_country_flag = a }
            ELSE_IF = { limit = { is_scope_type = fleet } set_fleet_flag = b }
            ELSE = { set_ship_flag = c }
        }
        optional = { if = { limit = { is_scope_type = country } set_country_flag = a } }
    "#,
    );
    let signatures = script_signatures(&db, p);
    let triggers = &signatures["scripted_trigger"];
    assert_eq!(triggers["predicate"].scope(This), &ScopeType::Any);
    assert_eq!(
        triggers["unguarded"].scope(This),
        &ScopeType::single("country")
    );
    assert_eq!(
        triggers["independent"].scope(This),
        &ScopeType::single("fleet")
    );
    assert_eq!(triggers["unguarded_chain"].scope(This), &ScopeType::Unknown);
    assert_eq!(triggers["nested"].scope(Root), &either("fleet", "ship"));
    assert_eq!(
        triggers["nested"].scope(This),
        &ScopeType::single("country")
    );
    let effects = &signatures["scripted_effect"];
    assert_eq!(effects["optional"].scope(This), &ScopeType::Any);
    assert_eq!(
        effects["apply"].scope(This),
        &ScopeType::Types(["country".into(), "fleet".into(), "ship".into()].into())
    );
}

#[test]
fn a_switch_runs_its_selector_in_the_enclosing_scope() {
    let mut db = Database::default();
    let p = project(
        &db,
        r#"
        same_ethic = {
            switch = {
                trigger = is_megastructure_type
                hall_a = { $IDEOLOGY$ = { has_ethic = ethics_a } }
                hall_b = { $IDEOLOGY$ = { has_ethic = ethics_b } }
            }
        }
        check = { same_ethic = { IDEOLOGY = root } }
        choose = { from = { has_technology = x } }
        script = { switch = { trigger = choose yes = { always = yes } } }
        dynamic = { switch = { trigger = $CHECK$ test = { always = yes } } }
        free = { switch = { trigger = is_scope_type country = { always = yes } } }
    "#,
        r#"
        inverted = { root = { inverted_switch = { trigger = IS_MEGASTRUCTURE_TYPE hall = {} } } }
        apply = { switch = { trigger = is_megastructure_type hall = { $OWNER$ = { set_country_flag = f } } } }
    "#,
    );
    for complete in [false, true] {
        p.set_complete(&mut db).to(complete);
        let signatures = script_signatures(&db, p);
        let triggers = &signatures["scripted_trigger"];
        let mega = ScopeType::single("megastructure");
        assert_eq!(triggers["same_ethic"].scope(This), &mega);
        assert_eq!(triggers["check"].scope(This), &mega);
        assert_eq!(
            triggers["script"].scope(From(1)),
            &ScopeType::single("country")
        );
        assert_eq!(triggers["dynamic"].scope(This), &ScopeType::Unknown);
        assert_eq!(triggers["free"].scope(This), &ScopeType::Any);
        let effects = &signatures["scripted_effect"];
        assert_eq!(effects["apply"].scope(This), &mega);
        assert_eq!(effects["inverted"].scope(This), &ScopeType::Any);
        assert_eq!(effects["inverted"].scope(Root), &mega);
    }
}

#[test]
fn an_aura_owner_reads_the_outer_scope_as_a_diplomatic_target() {
    let db = Database::default();
    let p = project(
        &db,
        r#"
        enemy = { OR = { is_country_type = a is_country_type = b } }
        hostile = {
            OR = {
                $SOURCE$ = {
                    OR = {
                        has_patron_aura = end_of_the_cycle
                        is_rival = prev
                        is_at_war_with = prev
                        OR = { is_hostile_to = prev is_hostile = prev }
                    }
                }
                OR = { is_pirate = yes enemy = yes }
                AND = {
                    has_origin = origin_mindwardens
                    $SOURCE$ = { is_country_type = exiled }
                }
            }
        }
        projected = { from = { hostile = { SOURCE = root } } }
        compared = { OR = { $LEFT$ = { is_nomadic = yes } $RIGHT$ = { is_planet_class = pc_ark } } }
        computed = { is_$TEST$ = yes }
    "#,
        "",
    );
    let signatures = script_signatures(&db, p);
    let triggers = &signatures["scripted_trigger"];
    let country = ScopeType::single("country");
    let hostile = &triggers["hostile"];
    assert_eq!(hostile.scope(This), &country);
    assert_eq!(hostile.scope(Prev(1)), &ScopeType::Any);
    assert_eq!(
        hostile.parameters["SOURCE"],
        ScriptParameter {
            ty: ParameterType::Scope(country.clone()),
            required: Required::Always
        }
    );
    assert_eq!(triggers["projected"].scope(From(1)), &country);
    assert_eq!(triggers["projected"].scope(This), &ScopeType::Any);
    assert_eq!(triggers["compared"].scope(This), &ScopeType::Unknown);
    assert_eq!(triggers["computed"].scope(This), &ScopeType::Unknown);
    assert_eq!(facts(&db, p).script_signatures, *signatures);
    assert!(diagnostics(&db, p).is_empty(), "{:?}", diagnostics(&db, p));
}

#[test]
fn a_reached_limit_restricts_the_remainder_of_the_chain() {
    let db = Database::default();
    let p = project(
        &db,
        r#"
        check = {
            if = { limit = { is_scope_type = megastructure } always = yes }
            else_if = { limit = { has_starbase_size = station } always = yes }
            else = { always = yes }
        }
        contradicted = {
            if = { limit = { is_scope_type = ship } has_fleet_flag = x }
            else = { OR = { has_fleet_flag = y has_ship_flag = y } }
        }
        separated = {
            if = { limit = { is_scope_type = country } has_technology = x }
            always = yes
            else = { has_ship_flag = x }
        }
        compound = {
            if = { limit = { is_scope_type = ship has_ship_flag = x } always = no }
            else = { always = yes }
        }
        other_slot = {
            if = { limit = { is_scope_type = ship } root = { has_technology = x } }
            else = { root = { has_technology = y } }
        }
    "#,
        "",
    );
    let triggers = &script_signatures(&db, p)["scripted_trigger"];
    assert_eq!(
        triggers["check"].scope(This),
        &either("megastructure", "starbase")
    );
    assert_eq!(
        triggers["contradicted"].scope(This),
        &ScopeType::single("fleet")
    );
    assert_eq!(
        triggers["separated"].scope(This),
        &ScopeType::single("ship")
    );
    assert_eq!(triggers["compound"].scope(This), &ScopeType::single("ship"));
    assert_eq!(triggers["other_slot"].scope(This), &ScopeType::Any);
    assert_eq!(
        triggers["other_slot"].scope(Root),
        &ScopeType::single("country")
    );
}

#[test]
fn parameter_scopes_keep_each_push_and_the_original_caller_separate() {
    let db = Database::default();
    let p = project(
        &db,
        r#"
        single = { $WHO$ = { has_patron_aura = x } }
        guarded = { $WHO$? = { has_patron_aura = x } }
        via_call = { $WHO$ = { helper = yes } }
        helper = { has_technology = x prev = { has_fleet_flag = f } }
        deeper = { $WHO$ = { capital_scope = { is_ship = prevprev } } }
        ordinary = { OR = { $WHO$ = { has_sensor_link_from = prev } always = yes } }
        fragment = { is_$WHO$ = { has_technology = x } }
        outer_slots = { $WHO$ = { root = { has_ship_flag = f } from = { has_technology = t } } }
    "#,
        r#"
        reward = { $EMPIRE$ = { add_opinion_modifier = { who = prev modifier = example } } }
    "#,
    );
    let signatures = script_signatures(&db, p);
    let triggers = &signatures["scripted_trigger"];
    for name in ["single", "guarded", "via_call", "deeper"] {
        assert_eq!(
            triggers[name].parameters["WHO"].ty,
            ParameterType::Scope(ScopeType::single("country")),
            "{name}"
        );
    }
    assert_eq!(triggers["single"].scope(This), &ScopeType::Unknown);
    assert_eq!(
        triggers["via_call"].scope(This),
        &ScopeType::single("fleet")
    );
    assert_eq!(triggers["via_call"].scope(Prev(1)), &ScopeType::Any);
    assert_eq!(triggers["deeper"].scope(This), &ScopeType::single("ship"));
    assert_eq!(triggers["deeper"].scope(Prev(2)), &ScopeType::Any);
    assert_eq!(triggers["ordinary"].scope(This), &ScopeType::Any);
    assert_eq!(
        triggers["fragment"].parameters["WHO"].ty,
        ParameterType::Token
    );
    assert_eq!(triggers["fragment"].scope(This), &ScopeType::Unknown);
    assert_eq!(
        triggers["outer_slots"].scope(Root),
        &ScopeType::single("ship")
    );
    assert_eq!(
        triggers["outer_slots"].scope(From(1)),
        &ScopeType::single("country")
    );
    let reward = &signatures["scripted_effect"]["reward"];
    assert_eq!(
        reward.parameters["EMPIRE"].ty,
        ParameterType::Scope(ScopeType::single("country"))
    );
    assert!(
        matches!(reward.scope(This), ScopeType::Types(s) if s.contains("country") && !s.contains("dlc_recommendation"))
    );
}

#[test]
fn alternatives_with_different_previous_scope_operands_are_not_a_conjunction() {
    let db = Database::default();
    let p = project(
        &db,
        r#"
        choose = { $WHO$ = { OR = { is_ship = prev has_sensor_link_from = prev } } }
        separate = { OR = {
            AND = { has_ship_flag = x $WHO$ = { is_ship = prev } }
            has_technology = x
        } }
    "#,
        "",
    );
    let triggers = &script_signatures(&db, p)["scripted_trigger"];
    for name in ["choose", "separate"] {
        assert_eq!(
            triggers[name].scope(This),
            &either("country", "ship"),
            "{name}"
        );
    }
}

#[test]
fn switches_resolve_cycles_and_do_not_treat_ordinary_trigger_fields_as_selectors() {
    let db = Database::default();
    let p = project(
        &db,
        r#"
        first = { switch = { trigger = second yes = { always = yes } } }
        second = { first = yes has_technology = t }
    "#,
        r#"
        export = { export_trigger_value_to_variable = { trigger = is_megastructure_type variable = v } }
        call = { switch = { trigger = first yes = { } } }
    "#,
    );
    let signatures = script_signatures(&db, p);
    assert_eq!(
        signatures["scripted_trigger"]["first"].scope(This),
        &ScopeType::single("country")
    );
    assert_eq!(
        signatures["scripted_effect"]["call"].scope(This),
        &ScopeType::single("country")
    );
    assert!(
        matches!(signatures["scripted_effect"]["export"].scope(This), ScopeType::Types(s) if s.contains("country") && s.contains("megastructure"))
    );
}

#[test]
fn editing_a_selector_refreshes_its_callers_and_the_scope_of_a_parameter() {
    let mut db = Database::default();
    let effects = r#"
        apply = { switch = { trigger = check yes = {} } }
        nested = { $TARGET$ = { apply = yes } }
    "#;
    let p = project(&db, "", effects);
    let file = p.files(&db)[0];
    let first = "check = { has_technology = x }";
    for (text, expected) in [
        (first, ScopeType::single("country")),
        ("check = { has_ship_flag = a }", ScopeType::single("ship")),
        ("", ScopeType::Unknown),
        (first, ScopeType::single("country")),
    ] {
        file.set_text(&mut db).to(text.into());
        let fresh = Database::default();
        let rebuilt = project(&fresh, text, effects);
        assert_eq!(facts(&db, p), facts(&fresh, rebuilt));
        assert_eq!(diagnostics(&db, p), diagnostics(&fresh, rebuilt));
        let signatures = &script_signatures(&db, p)["scripted_effect"];
        assert_eq!(signatures["apply"].scope(This), &expected);
        let target = &signatures["nested"].parameters["TARGET"];
        let ty = if expected == ScopeType::Unknown {
            ParameterType::Token
        } else {
            ParameterType::Scope(expected)
        };
        assert_eq!(target.ty, ty);
    }
}

#[test]
fn a_free_alternative_does_not_constrain_other_slots_even_in_cycles() {
    let db = Database::default();
    let p = project(
        &db,
        r#"
        recursive = { $P$ = { OR = {
            AND = { recursive = yes is_ship = root is_ship = from }
            always = yes
        } } }
        guarded = { $P$ = { OR = {
            AND = {
                is_ship = prev
                prev = { if = { limit = { is_scope_type = country } guarded = { P = $P$ } } }
            }
            has_ship_flag = marked
        } } }
        free = { $P$ = { OR = { is_ship = prev always = yes } } }
        outer_free = { OR = { $P$ = { OR = { is_ship = prev always = yes } } has_technology = x } }
        mixed = { $P$ = { OR = { is_ship = prev prev = { has_technology = x } } } }
    "#,
        "",
    );
    let triggers = &script_signatures(&db, p)["scripted_trigger"];
    assert_eq!(triggers["recursive"].scope(Root), &ScopeType::Any);
    assert_eq!(triggers["recursive"].scope(From(1)), &ScopeType::Any);
    assert_eq!(triggers["guarded"].scope(This), &ScopeType::single("ship"));
    assert_eq!(triggers["free"].scope(This), &ScopeType::Any);
    assert_eq!(triggers["outer_free"].scope(This), &ScopeType::Any);
    assert_eq!(triggers["mixed"].scope(This), &either("country", "ship"));
}

#[test]
fn the_false_path_cannot_restore_the_type_excluded_by_a_guard() {
    let db = Database::default();
    let source = r#"
        bad = { if = { limit = { is_scope_type = ship } has_technology = x } has_ship_flag = y }
        excluded = {
            if = { limit = { is_scope_type = ship } has_technology = x }
            else = { has_planet_flag = x }
        }
        caller = { excluded = yes has_ship_flag = y }
        valid = { excluded = yes has_planet_flag = y }
    "#;
    let p = project(&db, source, "");
    let triggers = &script_signatures(&db, p)["scripted_trigger"];
    for key in ["bad", "caller"] {
        assert_eq!(triggers[key].scope(This), &ScopeType::Unknown, "{key}");
    }
    // The carrier group includes ship. Only its planet member survives.
    assert_eq!(triggers["valid"].scope(This), &either("planet", "colony"));
    let library = facts(&db, p);
    let file = File::new(
        &db,
        "common/scripted_triggers/local.txt".into(),
        "local = { excluded = yes has_ship_flag = y }".into(),
    );
    let local = Project::builder("src/mod.pdx".into(), vec![file], pdx_rules::bundled())
        .vanilla(Some(library.into()))
        .new(&db);
    assert_eq!(
        script_signatures(&db, local)["scripted_trigger"]["local"].scope(This),
        &ScopeType::Unknown
    );
}

#[test]
fn optional_scope_parameters_get_types_without_restricting_the_caller() {
    let db = Database::default();
    let p = project(
        &db,
        r#"
        isolated = { [[P] $P$ = { has_patron_aura = x root = { has_ship_flag = y } is_rival = prev } ] }
        by_call = { [[ENABLE] $P$ = { test = yes } ] }
        test = { has_technology = x from = { has_fleet_flag = f } }
        conflict = { [[ENABLE] $P$ = { has_patron_aura = x } ] is_ship = $P$ }
    "#,
        "",
    );
    let triggers = &script_signatures(&db, p)["scripted_trigger"];
    for key in ["isolated", "by_call"] {
        assert_eq!(
            triggers[key].parameters["P"].ty,
            ParameterType::Scope(ScopeType::single("country")),
            "{key}"
        );
        assert!(triggers[key].scopes.is_empty(), "{key}");
    }
    assert_eq!(
        triggers["isolated"].parameters["P"].required,
        Required::Never
    );
    let errors = diagnostics(&db, p);
    assert_eq!(errors.len(), 2, "{errors:?}");
    assert!(
        errors
            .iter()
            .all(|e| e.code == pdx_analysis::Code::ParameterConflict)
    );
}

#[test]
fn invalid_selectors_and_guards_do_not_split_scope_requirements() {
    let db = Database::default();
    let p = project(
        &db,
        r#"
        bad_switch = { switch = { trigger != is_megastructure_type x = { always = yes } } }
        bad_guard = { if = { limit = { is_scope_type = carrier } has_ship_flag = f } else = { has_fleet_flag = f } }
    "#,
        "",
    );
    let triggers = &script_signatures(&db, p)["scripted_trigger"];
    for key in ["bad_switch", "bad_guard"] {
        assert_eq!(triggers[key].scope(This), &ScopeType::Unknown, "{key}");
    }
}

#[test]
fn a_recursive_previous_scope_test_is_independent_of_file_order() {
    let db = Database::default();
    let file = |name: &str, text: &str| {
        File::new(
            &db,
            format!("common/scripted_triggers/{name}.txt").into(),
            text.into(),
        )
    };
    let a = file(
        "a",
        r#"
        a = { $P$ = { OR = {
            is_ship = prev
            AND = { has_ship_flag = x prev = { b = yes } }
        } } }
    "#,
    );
    let b = file("b", "b = { a = yes has_technology = x }");
    for files in [vec![a, b], vec![b, a]] {
        let p = Project::new(&db, "src/mod.pdx".into(), files, pdx_rules::bundled());
        let triggers = &script_signatures(&db, p)["scripted_trigger"];
        assert_eq!(triggers["a"].scope(This), &either("ship", "country"));
        assert_eq!(triggers["b"].scope(This), &ScopeType::single("country"));
    }
}

#[test]
fn explicit_receivers_stay_local_to_their_own_alternative() {
    let db = Database::default();
    let p = project(
        &db,
        r#"
        direct = { OR = {
            $P$ = { prev = { has_ship_flag = x } is_ship = prev }
            has_technology = x
        } }
        helper = { always = yes }
        called = { $P$ = { OR = {
            is_ship = prev
            AND = { has_ship_flag = x helper = yes }
        } } }
        inline = { $P$ = { OR = {
            is_ship = prev
            AND = { has_ship_flag = x always = yes }
        } } }
    "#,
        "",
    );
    let triggers = &script_signatures(&db, p)["scripted_trigger"];
    assert_eq!(triggers["direct"].scope(This), &either("country", "ship"));
    assert_eq!(triggers["called"].scope(This), &ScopeType::single("ship"));
    assert_eq!(triggers["called"], triggers["inline"]);
}

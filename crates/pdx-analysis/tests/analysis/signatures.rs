use pdx_analysis::{
    Argument, Code, Database, File, ParameterType, Project, Required, ScriptParameter, Setter,
    Severity, diagnostics, facts,
    scope::{ScopeSlot::*, ScopeType},
    script_signatures,
};

const TRIGGERS: &str = "common/scripted_triggers/probes.txt";
const EFFECTS: &str = "common/scripted_effects/probes.txt";

fn project(db: &Database, inputs: &[(&str, &str)]) -> Project {
    let files = inputs
        .iter()
        .map(|(path, text)| File::new(db, (*path).into(), (*text).into()))
        .collect();
    Project::new(db, "src/mod.pdx".into(), files, pdx_rules::bundled())
}

#[test]
fn exports_a_signature_without_the_body_or_default() {
    let db = Database::default();
    let p = project(
        &db,
        &[(
            EFFECTS,
            r#"
        probe_grant_tech = { give_technology = { tech = $TECH$ message = no } }
        bonus = { add_resource = { energy = $AMOUNT|12345$ } }
        free = { hidden_effect = {} }
        uncertain = { unknown_effect = yes }
    "#,
        )],
    );
    let signatures = script_signatures(&db, p);
    let effects = &signatures["scripted_effect"];
    let grant = &effects["probe_grant_tech"];
    assert_eq!(grant.scope(This), &ScopeType::single("country"));
    assert_eq!(grant.scope(Root), &ScopeType::Any);
    assert_eq!(grant.parameters.len(), 1);
    assert_eq!(
        grant.parameters["TECH"],
        ScriptParameter {
            ty: ParameterType::Id("technology".into()),
            required: Required::Always
        }
    );
    assert_eq!(
        effects["bonus"].parameters["AMOUNT"],
        ScriptParameter {
            ty: ParameterType::Float,
            required: Required::Never
        }
    );
    assert_eq!(effects["free"].scope(This), &ScopeType::Any);
    assert_eq!(effects["uncertain"].scope(This), &ScopeType::Unknown);
    let exported = facts(&db, p);
    assert_eq!(&exported.script_signatures, signatures);
    assert!(!format!("{:?}", exported.script_signatures).contains("12345"));
    assert!(diagnostics(&db, p).is_empty());
}

#[test]
fn requirements_follow_cycles_and_bind_to_the_call_context() {
    let db = Database::default();
    let p = project(
        &db,
        &[(
            EFFECTS,
            r#"
        first = { second = { TARGET = $TECH$ } }
        second = {
            first = yes
            give_technology = { tech = $TARGET$ }
            root = { set_ship_flag = a }
            fromfrom = { set_fleet_flag = a }
            prev = { set_leader_flag = a }
        }
        wrap = { from = { first = yes } }
        relink = { root.capital_scope = { prev = { set_fleet_flag = a } } }
        loop_a = { loop_b = yes }
        loop_b = { loop_a = yes }
    "#,
        )],
    );
    let effects = &script_signatures(&db, p)["scripted_effect"];
    for name in ["first", "second"] {
        let signature = &effects[name];
        assert_eq!(signature.scope(This), &ScopeType::single("country"));
        assert_eq!(signature.scope(Root), &ScopeType::single("ship"));
        assert_eq!(signature.scope(From(1)), &ScopeType::Any);
        assert_eq!(signature.scope(From(2)), &ScopeType::single("fleet"));
        assert_eq!(signature.scope(Prev(1)), &ScopeType::single("leader"));
    }
    assert_eq!(
        effects["first"].parameters["TECH"].ty,
        ParameterType::Id("technology".into())
    );
    let wrap = &effects["wrap"];
    assert_eq!(wrap.scope(From(1)), &ScopeType::single("country"));
    assert_eq!(wrap.scope(This), &ScopeType::single("leader"));
    assert_eq!(wrap.scope(Prev(1)), &ScopeType::Any);
    assert_eq!(wrap.scope(Root), &ScopeType::single("ship"));
    assert_eq!(effects["relink"].scope(Root), &ScopeType::single("country"));
    assert_eq!(effects["relink"].scope(This), &ScopeType::single("fleet"));
    assert_eq!(effects["loop_a"], effects["loop_b"]);
    let errors = diagnostics(&db, p);
    assert_eq!(errors.len(), 2, "{errors:?}");
    for error in errors {
        assert_eq!(error.code, Code::MissingArgument);
        assert_eq!(
            error.arguments,
            [
                Argument::Id("first".into()),
                Argument::FieldName("TECH".into())
            ]
        );
    }
}

#[test]
fn guards_control_requiredness_and_keep_their_own_parameters_optional() {
    let db = Database::default();
    let p = project(
        &db,
        &[(
            "src/mod.pdx",
            r#"
        bonus: scripted_effect = {
            # $COMMENT$ [[COMMENT] ]
            [[ENERGY]
                add_resource = { energy = $AMOUNT$ }
                [[!FREE] set_country_flag = prefix_$LABEL$ ]
                set_country_flag = $FLAG$
            ]
            [[!ENERGY] set_country_flag = $FLAG$ ]
            [[LIMIT] set_country_flag = $LIMIT$ ]
            [[!SKIP] add_research_option = $TECH$ ]
            log = "λ $LABEL$_$OTHER|fallback$"
        }
    "#,
        )],
    );
    let params = &script_signatures(&db, p)["scripted_effect"]["bonus"].parameters;
    assert!(!params.contains_key("COMMENT"));
    assert_eq!(params["ENERGY"].ty, ParameterType::Unknown);
    assert_eq!(params["AMOUNT"].ty, ParameterType::Float);
    assert_eq!(
        params["AMOUNT"].required,
        Required::Present("ENERGY".into())
    );
    assert_eq!(params["TECH"].required, Required::Absent("SKIP".into()));
    assert_eq!(params["LABEL"].ty, ParameterType::Token);
    assert_eq!(params["LABEL"].required, Required::Always);
    assert_eq!(
        params["FLAG"].ty,
        ParameterType::Name(["country_flag".into()].into())
    );
    assert_eq!(params["FLAG"].required, Required::Always);
    for name in ["ENERGY", "FREE", "LIMIT", "OTHER", "SKIP"] {
        assert_eq!(params[name].required, Required::Never, "{name}");
    }
}

#[test]
fn insertion_sites_and_fragments_use_the_surrounding_rules() {
    let db = Database::default();
    let p = project(
        &db,
        &[(
            EFFECTS,
            r#"
        visit = {
            every_controlled_planet = { limit = { $CONDITION$ } $ACTION$ }
            add_research_option = $TECH$
            set_country_flag = prefix_$TECH$
            is_$NAME$ = yes
        }
    "#,
        )],
    );
    let signature = &script_signatures(&db, p)["scripted_effect"]["visit"];
    let params = &signature.parameters;
    assert_eq!(
        params["CONDITION"].ty,
        ParameterType::Trigger(ScopeType::single("planet"))
    );
    assert_eq!(
        params["ACTION"].ty,
        ParameterType::Effect(ScopeType::single("planet"))
    );
    assert_eq!(params["TECH"].ty, ParameterType::Id("technology".into()));
    assert_eq!(params["NAME"].ty, ParameterType::Token);
    assert_eq!(signature.scope(This), &ScopeType::single("country"));
    assert!(diagnostics(&db, p).is_empty());
}

#[test]
fn only_incompatible_uses_get_errors_even_without_a_call() {
    let db = Database::default();
    let source = r#"# λ
        conflict = {
            has_technology = "$ID$"
            has_country_flag = prefix_$ID$
            has_building = $ID$
        }
        fits = { always = $B$ has_building = $B$ }
    "#;
    let p = project(&db, &[(TRIGGERS, source)]);
    let errors = diagnostics(&db, p);
    assert_eq!(errors.len(), 2, "{errors:?}");
    for (i, error) in errors.iter().enumerate() {
        assert_eq!(error.code, Code::ParameterConflict);
        assert_eq!(error.severity, Severity::Error);
        assert_eq!(&source[error.location.range.clone()], "$ID$");
        assert_eq!(error.related, [errors[1 - i].location.clone()]);
    }
    let triggers = &script_signatures(&db, p)["scripted_trigger"];
    assert_eq!(triggers["fits"].parameters["B"].ty, ParameterType::Bool);
}

#[test]
fn script_names_can_be_shared_and_numeric_fields_can_read_variables() {
    let db = Database::default();
    let source = r#"
        shared = {
            set_global_flag = $FLAG$
            set_country_flag = $FLAG$
            set_country_flag = $TECH$
            add_research_option = $TECH$
            set_variable = { which = $VAR$ value = 2 }
            while = { count = $VAR$ add_resource = { energy = 1 mult = $VAR$ } }
        }
    "#;
    let p = project(&db, &[(EFFECTS, source)]);
    let params = &script_signatures(&db, p)["scripted_effect"]["shared"].parameters;
    assert_eq!(
        params["FLAG"].ty,
        ParameterType::Name(["country_flag".into(), "global_flag".into()].into())
    );
    assert_eq!(params["TECH"].ty, ParameterType::Id("technology".into()));
    assert_eq!(
        params["VAR"].ty,
        ParameterType::Name(["variable".into()].into())
    );
    assert!(diagnostics(&db, p).is_empty(), "{:?}", diagnostics(&db, p));
}

#[test]
fn calls_check_library_signatures_without_exporting_their_definitions() {
    let db = Database::default();
    let game = facts(
        &db,
        project(&db, &[(EFFECTS, "give = { add_research_option = $TECH$ }")]),
    );
    let dependency = facts(
        &db,
        project(
            &db,
            &[(TRIGGERS, "test = { from = { has_technology = $ID$ } }")],
        ),
    );
    let source = r#"
        wrapper = {
            if = { limit = { test = { ID = $X$ } } give = { TECH = $Y$ } }
            capital_scope = { give = yes }
        }
    "#;
    let file = File::new(&db, EFFECTS.into(), source.into());
    let p = Project::builder("src/mod.pdx".into(), vec![file], pdx_rules::bundled())
        .vanilla(Some(game.into()))
        .dependencies(vec![("dep".into(), dependency.into())])
        .new(&db);
    let local = facts(&db, p);
    assert_eq!(local.script_signatures.len(), 1);
    let effects = &local.script_signatures["scripted_effect"];
    assert_eq!(effects.len(), 1);
    let wrapper = &effects["wrapper"];
    assert_eq!(wrapper.scope(This), &ScopeType::single("country"));
    assert_eq!(wrapper.scope(From(1)), &ScopeType::single("country"));
    for name in ["X", "Y"] {
        assert_eq!(
            wrapper.parameters[name].ty,
            ParameterType::Id("technology".into())
        );
    }
    let errors = diagnostics(&db, p);
    assert_eq!(errors.len(), 2, "{errors:?}");
    assert_eq!(errors[0].code, Code::ScopeMismatch);
    assert_eq!(errors[1].code, Code::MissingArgument);
    for error in errors {
        assert_eq!(error.location.range.start, source.rfind("give").unwrap());
        assert!(error.related.is_empty());
        assert_eq!(
            error.arguments.last(),
            Some(&Argument::Library("vanilla".into()))
        );
    }
}

#[test]
fn nested_guards_preserve_conditions_without_restricting_the_callers_scope() {
    let db = Database::default();
    let source = r#"
        guarded = {
            [[A] [[!B] add_research_option = $X$ ] ]
            [[C] add_research_option = $X$ ]
            [[!C] [[C] add_building = $X$ ] ]
            [[!NEEDED] set_country_flag = $NEEDED$ ]
            [[A] add_resource = { energy = $COUNT|5$ } ]
        }
    "#;
    let p = project(&db, &[(EFFECTS, source)]);
    let signature = &script_signatures(&db, p)["scripted_effect"]["guarded"];
    assert_eq!(signature.scope(This), &ScopeType::Any);
    assert_eq!(
        signature.parameters["X"],
        ScriptParameter {
            ty: ParameterType::Id("technology".into()),
            required: Required::Any(vec![
                Required::All(vec![
                    Required::Present("A".into()),
                    Required::Absent("B".into())
                ]),
                Required::Present("C".into())
            ])
        }
    );
    assert_eq!(signature.parameters["NEEDED"].required, Required::Always);
    assert_eq!(signature.parameters["COUNT"].required, Required::Never);
    assert!(diagnostics(&db, p).is_empty());
}

#[test]
fn conditional_fragments_retain_names_but_do_not_guess_the_missing_structure() {
    let db = Database::default();
    let source = r#"
        split = {
            [[OPEN] owner = { save_event_target_as = $ID$ [[!HIDE] name = $LABEL$ ] ]
            [[OPEN] } ]
        }
    "#;
    let p = project(&db, &[(EFFECTS, source)]);
    let params = &script_signatures(&db, p)["scripted_effect"]["split"].parameters;
    assert_eq!(params["OPEN"].required, Required::Never);
    assert_eq!(params["HIDE"].required, Required::Never);
    assert_eq!(params["ID"].ty, ParameterType::Unknown);
    assert_eq!(params["ID"].required, Required::Present("OPEN".into()));
    assert_eq!(
        params["LABEL"].required,
        Required::All(vec![
            Required::Present("OPEN".into()),
            Required::Absent("HIDE".into())
        ])
    );
}

#[test]
fn trigger_alternatives_union_each_slot_and_nested_conjunctions_intersect() {
    let db = Database::default();
    let source = r#"
        fleet_or_ship = { OR = { has_ship_flag = f has_fleet_flag = f } }
        narrow = { fleet_or_ship = yes has_planet_flag = f }
        free = { or = { AND = { fleet_or_ship = yes root = { has_technology = t } } always = yes } }
        mixed = { from = { missing = yes } root = { has_technology = t } }
        unknown_call = { mixed = yes }
        caller = { OR = { has_technology = t fleet_or_ship = yes } }
    "#;
    let p = project(&db, &[(TRIGGERS, source)]);
    let triggers = &script_signatures(&db, p)["scripted_trigger"];
    let fleet_or_ship = ScopeType::Types(["ship".into(), "fleet".into()].into());
    assert_eq!(triggers["fleet_or_ship"].scope(This), &fleet_or_ship);
    assert_eq!(triggers["narrow"].scope(This), &ScopeType::single("ship"));
    assert_eq!(triggers["free"].scope(This), &ScopeType::Any);
    assert_eq!(triggers["free"].scope(Root), &ScopeType::Any);
    assert_eq!(triggers["unknown_call"].scope(This), &ScopeType::Any);
    assert_eq!(
        triggers["unknown_call"].scope(Root),
        &ScopeType::single("country")
    );
    assert_eq!(triggers["unknown_call"].scope(From(1)), &ScopeType::Unknown);
    assert_eq!(
        triggers["caller"].scope(This),
        &ScopeType::Types(["country".into(), "ship".into(), "fleet".into()].into())
    );
}

#[test]
fn contradictory_cycles_have_unknown_scope_in_both_file_orders() {
    let db = Database::default();
    let a = (EFFECTS, "a = { b = yes set_country_flag = f }");
    let b = (
        "common/scripted_effects/other.txt",
        "b = { a = yes set_ship_flag = f root = { set_fleet_flag = f } }",
    );
    for order in [[a, b], [b, a]] {
        let p = project(&db, &order);
        let signatures = script_signatures(&db, p);
        for name in ["a", "b"] {
            let signature = &signatures["scripted_effect"][name];
            assert_eq!(signature.scope(This), &ScopeType::Unknown);
            assert_eq!(signature.scope(Root), &ScopeType::single("fleet"));
        }
    }
}

#[test]
fn coverage_counts_bodies_and_does_not_combine_conflicts_across_duplicates() {
    let db = Database::default();
    let p = project(
        &db,
        &[(
            TRIGGERS,
            r#"
        repeat = { has_technology = $X$ }
        repeat = { has_building = $X$ }
        use_repeat = { repeat = yes }
        free = { always = yes }
    "#,
        )],
    );
    assert_eq!(
        pdx_analysis::script_inference_coverage(&db, p)["scripted_trigger"],
        pdx_analysis::ScriptInferenceCoverage {
            narrowed: 2,
            unrestricted: 1,
            unknown: 1
        }
    );
    assert!(diagnostics(&db, p).is_empty());
    assert_eq!(
        script_signatures(&db, p)["scripted_trigger"]["use_repeat"].scope(This),
        &ScopeType::Unknown
    );
}

#[test]
fn a_rule_replacement_leaves_other_inputs_and_previous_slots_open() {
    let db = Database::default();
    let source = r#"
        make = {
            create_bypass = {
                owner = root type = example
                effect = {
                    from = { set_fleet_flag = x }
                    fromfrom = { set_megastructure_flag = x }
                    fromfromfrom = { set_country_flag = x }
                    root = { set_leader_flag = x }
                    prevprev = { set_ship_flag = x }
                }
            }
        }
    "#;
    let p = project(&db, &[(EFFECTS, source)]);
    let signature = &script_signatures(&db, p)["scripted_effect"]["make"];
    assert_eq!(signature.scope(This), &ScopeType::single("megastructure"));
    assert_eq!(signature.scope(From(1)), &ScopeType::single("fleet"));
    assert_eq!(signature.scope(From(2)), &ScopeType::Any);
    assert_eq!(signature.scope(From(3)), &ScopeType::single("country"));
    assert_eq!(signature.scope(Root), &ScopeType::single("leader"));
    assert_eq!(signature.scope(Prev(2)), &ScopeType::single("ship"));
}

#[test]
fn inline_arguments_keep_their_own_source_spans() {
    let db = Database::default();
    let source = r#"# λ
        bad = { inline_script = { script = check_both T = $ID$ B = $ID$ } }
    "#;
    let p = project(
        &db,
        &[
            (TRIGGERS, source),
            (
                "common/inline_scripts/check_both.txt",
                "has_technology = $T$ has_building = $B$",
            ),
        ],
    );
    let errors = diagnostics(&db, p);
    assert_eq!(errors.len(), 2, "{errors:?}");
    for (error, (start, _)) in errors.iter().zip(source.match_indices("$ID$")) {
        assert_eq!(error.code, Code::ParameterConflict);
        assert_eq!(error.location.path, std::path::Path::new(TRIGGERS));
        assert_eq!(error.location.range, start..start + 4);
    }
}

#[test]
fn dynamic_keys_do_not_move_their_children_into_the_callers_scope() {
    let mut db = Database::default();
    let source = "grant = { $TARGET$ = { add_research_option = $TECH$ } }";
    let p = project(&db, &[(EFFECTS, source)]);
    for complete in [false, true] {
        p.set_complete(&mut db).to(complete);
        let signature = &script_signatures(&db, p)["scripted_effect"]["grant"];
        assert_eq!(signature.scope(This), &ScopeType::Unknown);
        assert_eq!(
            signature.parameters["TECH"].ty,
            ParameterType::Id("technology".into())
        );
    }
}

#[test]
fn a_parameterized_operator_still_has_a_typed_operand() {
    let db = Database::default();
    let source = "matches = { has_technology $OP$ $TECH$ }";
    let p = project(&db, &[(TRIGGERS, source)]);
    let signature = &script_signatures(&db, p)["scripted_trigger"]["matches"];
    assert_eq!(signature.scope(This), &ScopeType::single("country"));
    assert_eq!(signature.parameters["OP"].ty, ParameterType::Token);
    assert_eq!(
        signature.parameters["TECH"].ty,
        ParameterType::Id("technology".into())
    );
}

#[test]
fn forwarding_cycles_converge_when_rules_list_the_same_forms_in_different_orders() {
    let db = Database::default();
    let rules = pdx_rules::Rules::load(&[(
        "forms.cwt",
        r#"
        types = {
            type[scripted_trigger] = { path = "game/common/scripted_triggers" }
            type[building] = {}
        }
        scripted_trigger = {
            ## cardinality = 0..inf
            alias_name[trigger] = alias_match_left[trigger]
        }
        alias[trigger:left] = bool
        alias[trigger:left] = <building>
        alias[trigger:right] = <building>
        alias[trigger:right] = bool
    "#,
    )])
    .unwrap();
    let source = r#"
        a = { b = { X = $X$ } left = $X$ }
        b = { c = { X = $X$ } right = $X$ }
        c = { a = { X = $X$ } left = $X$ }
    "#;
    let file = File::new(&db, TRIGGERS.into(), source.into());
    let p = Project::new(&db, "mod.pdx".into(), vec![file], rules.into());
    let triggers = &script_signatures(&db, p)["scripted_trigger"];
    assert_eq!(triggers["a"], triggers["b"]);
    assert_eq!(triggers["a"], triggers["c"]);
    assert_eq!(
        triggers["a"].parameters["X"].ty,
        ParameterType::OneOf(vec![
            ParameterType::Bool,
            ParameterType::Id("building".into())
        ])
    );
}

#[test]
fn conflicts_in_a_forwarding_cycle_keep_the_original_type_evidence() {
    let db = Database::default();
    let source = r#"
        a = { has_technology = $X$ b = { Y = $X$ } }
        b = { root = { has_active_building = $Y$ } a = { X = $Y$ } }
    "#;
    let p = project(&db, &[(TRIGGERS, source)]);
    let errors = diagnostics(&db, p);
    assert_eq!(errors.len(), 2, "{errors:?}");
    for (error, name) in errors.iter().zip(["$X$", "$Y$"]) {
        assert_eq!(error.code, Code::ParameterConflict);
        assert_eq!(error.location.range.start, source.find(name).unwrap());
    }
}

#[test]
fn an_absent_arguments_fallback_does_not_constrain_its_supplied_value() {
    let db = Database::default();
    let source = r#"
        probe = {
            [[!ID] root = { has_technology = $ID|tech_example$ } ]
            [[ID] has_active_building = $ID$ ]
        }
    "#;
    let p = project(&db, &[(TRIGGERS, source)]);
    assert!(diagnostics(&db, p).is_empty(), "{:?}", diagnostics(&db, p));
    assert_eq!(
        script_signatures(&db, p)["scripted_trigger"]["probe"].parameters["ID"],
        ScriptParameter {
            ty: ParameterType::Id("building".into()),
            required: Required::Never
        }
    );
}

#[test]
fn parameterized_operators_start_their_own_or_arms() {
    let db = Database::default();
    let source = r#"
        first = { OR = { has_technology $OP$ $TECH$ has_ship_flag = f } }
        last = { OR = { has_ship_flag = f has_technology $OP$ $TECH$ } }
    "#;
    let p = project(&db, &[(TRIGGERS, source)]);
    let triggers = &script_signatures(&db, p)["scripted_trigger"];
    let either = ScopeType::Types(["country".into(), "ship".into()].into());
    for name in ["first", "last"] {
        assert_eq!(triggers[name].scope(This), &either);
    }
}

#[test]
fn links_in_scope_operands_constrain_their_input_without_pushing_a_new_scope() {
    let db = Database::default();
    let source = r#"
        probe = { exists = root.capital_scope has_ship_flag = f }
        dynamic = { exists $OP$ root.capital_scope has_ship_flag = f }
        ambiguous = { has_technology = root.capital_scope }
    "#;
    let p = project(&db, &[(TRIGGERS, source)]);
    let triggers = &script_signatures(&db, p)["scripted_trigger"];
    assert_eq!(triggers["probe"].scope(Root), &ScopeType::single("country"));
    assert_eq!(triggers["probe"].scope(This), &ScopeType::single("ship"));
    assert_eq!(triggers["dynamic"].scopes, triggers["probe"].scopes);
    assert_eq!(triggers["ambiguous"].scope(Root), &ScopeType::Any);
}

#[test]
fn scope_aliases_cannot_keep_a_call_cycle_running() {
    let db = Database::default();
    let rules = pdx_rules::Rules::load(&[(
        "aliases.cwt",
        r#"
        scopes = { System = { aliases = { system galactic_object } } }
        types = { type[scripted_trigger] = { path = "game/common/scripted_triggers" } }
        scripted_trigger = {
            ## cardinality = 0..inf
            alias_name[trigger] = alias_match_left[trigger]
        }
        ## scopes = system
        alias[trigger:left] = bool
        ## scopes = galactic_object
        alias[trigger:right] = bool
    "#,
    )])
    .unwrap();
    let source = r#"
        a = { left = yes b = yes }
        b = { right = yes c = yes }
        c = { left = yes a = yes }
    "#;
    let file = File::new(&db, TRIGGERS.into(), source.into());
    let p = Project::new(&db, "mod.pdx".into(), vec![file], rules.into());
    let triggers = &script_signatures(&db, p)["scripted_trigger"];
    assert_eq!(triggers["a"], triggers["b"]);
    assert_eq!(triggers["a"], triggers["c"]);
    assert!(matches!(triggers["a"].scope(This), ScopeType::Types(types) if types.len() == 1));
}

#[test]
fn a_parameterized_event_target_is_an_independent_scope() {
    let db = Database::default();
    let source = r#"
        probe = {
            event_target:$TARGET$ = {
                has_ship_flag = x
                root = { has_technology = $TECH$ }
            }
        }
    "#;
    let p = project(&db, &[(TRIGGERS, source)]);
    let signature = &script_signatures(&db, p)["scripted_trigger"]["probe"];
    assert_eq!(signature.scope(This), &ScopeType::Any);
    assert_eq!(signature.scope(Root), &ScopeType::single("country"));
    assert_eq!(signature.parameters["TARGET"].ty, ParameterType::Token);
    assert_eq!(
        signature.parameters["TECH"].ty,
        ParameterType::Id("technology".into())
    );
}

#[test]
fn dependency_order_does_not_select_a_signature_when_requirements_differ() {
    let db = Database::default();
    let library = |text| facts(&db, project(&db, &[(EFFECTS, text)])).into();
    let a = (
        "a".to_owned(),
        library("shared = { set_country_flag = $FLAG$ root = { add_research_option = $TECH$ } }"),
    );
    let b = (
        "b".to_owned(),
        library("shared = { set_ship_flag = $FLAG$ root = { add_research_option = $TECH$ } }"),
    );
    let file = File::new(
        &db,
        EFFECTS.into(),
        "test = { shared = { FLAG = $F$ TECH = $T$ } }".into(),
    );
    for dependencies in [vec![a.clone(), b.clone()], vec![b, a]] {
        let p = Project::builder("src/mod.pdx".into(), vec![file], pdx_rules::bundled())
            .dependencies(dependencies)
            .new(&db);
        let signature = &script_signatures(&db, p)["scripted_effect"]["test"];
        assert_eq!(signature.scope(This), &ScopeType::Unknown);
        assert_eq!(signature.scope(Root), &ScopeType::single("country"));
        assert_eq!(signature.parameters["F"].ty, ParameterType::Unknown);
        assert_eq!(
            signature.parameters["T"].ty,
            ParameterType::Id("technology".into())
        );
        let warnings = diagnostics(&db, p);
        assert_eq!(warnings.len(), 1);
        assert_eq!(warnings[0].code, Code::ConflictingSignatures);
        assert_eq!(warnings[0].severity, Severity::Warning);
    }
}

#[test]
fn forwarding_inside_an_argument_region_keeps_the_callees_type() {
    let db = Database::default();
    let source = r#"
        grant = { add_research_option = $TECH$ }
        wrapper = { grant = { [[ENABLE] TECH = $ARG$ ] } }
    "#;
    let p = project(&db, &[(EFFECTS, source)]);
    let wrapper = &script_signatures(&db, p)["scripted_effect"]["wrapper"];
    assert_eq!(
        wrapper.parameters["ARG"],
        ScriptParameter {
            ty: ParameterType::Id("technology".into()),
            required: Required::Present("ENABLE".into()),
        }
    );
}

#[test]
fn a_typed_scope_operand_restricts_its_slot_and_labels_scope_conflicts() {
    use pdx_analysis::Argument;
    let db = Database::default();
    let source = r#"
        probe = { is_in_sensor_range = from }
        bad = { is_ship = $VALUE$ has_sensor_link_from = $VALUE$ }
    "#;
    let p = project(&db, &[(TRIGGERS, source)]);
    let probe = &script_signatures(&db, p)["scripted_trigger"]["probe"];
    assert_eq!(
        probe.scope(From(1)),
        &ScopeType::Types(
            [
                "ship".into(),
                "fleet".into(),
                "planet".into(),
                "galactic_object".into()
            ]
            .into()
        )
    );
    assert_eq!(probe.scope(This), &ScopeType::single("country"));
    let errors = diagnostics(&db, p);
    assert_eq!(errors.len(), 2, "{errors:?}");
    assert_eq!(
        errors[0].arguments,
        [
            Argument::Id("VALUE".into()),
            Argument::ExpectedKind("scope<ship>".into()),
            Argument::ActualKind("scope<country>".into()),
        ]
    );
}

#[test]
fn script_arguments_must_work_in_every_insertion_scope() {
    let db = Database::default();
    let source = r#"
        probe = {
            set_country_flag = seen
            $ACTION$
            every_controlled_planet = { $ACTION$ }
        }
    "#;
    let p = project(&db, &[(EFFECTS, source)]);
    let action = &script_signatures(&db, p)["scripted_effect"]["probe"].parameters["ACTION"];
    assert_eq!(
        action.ty,
        ParameterType::Effect(ScopeType::Types(["country".into(), "planet".into()].into()))
    );
}

#[test]
fn overlapping_scope_hierarchies_keep_all_common_subscopes_in_a_cycle() {
    let db = Database::default();
    let rules = pdx_rules::Rules::load(&[(
        "multiple.cwt",
        r#"
        scopes = {
            a = {}
            b = {}
            c = { is_subscope_of = { a b } }
            d = { is_subscope_of = { a b } }
        }
        types = { type[scripted_trigger] = { path = "game/common/scripted_triggers" } }
        scripted_trigger = {
            ## cardinality = 0..inf
            alias_name[trigger] = alias_match_left[trigger]
        }
        ## scopes = { b c }
        alias[trigger:need_bc] = bool
        ## scopes = a
        alias[trigger:need_a] = bool
        ## scopes = { b d }
        alias[trigger:need_bd] = bool
    "#,
    )])
    .unwrap();
    let source = r#"
        first = { second = yes }
        second = { third = yes need_bc = yes need_a = yes }
        third = { first = yes need_bd = yes }
    "#;
    let file = File::new(&db, TRIGGERS.into(), source.into());
    let p = Project::new(&db, "mod.pdx".into(), vec![file], rules.into());
    let triggers = &script_signatures(&db, p)["scripted_trigger"];
    let common = ScopeType::Types(["c".into(), "d".into()].into());
    for name in ["first", "second", "third"] {
        assert_eq!(triggers[name].scope(This), &common);
    }
}

#[test]
fn mutually_exclusive_regions_accept_different_parameter_types() {
    let db = Database::default();
    let source = r#"
        choose = {
            [[TECH] has_technology = $ID$ ]
            [[!TECH] has_active_building = $ID$ ]
        }
        wrapper = { choose = { TECH = $CHOICE$ ID = $FORWARDED$ } }
        without_choice = { choose = { ID = $FORWARDED$ } }
    "#;
    let p = project(&db, &[(TRIGGERS, source)]);
    assert!(diagnostics(&db, p).is_empty(), "{:?}", diagnostics(&db, p));
    let triggers = &script_signatures(&db, p)["scripted_trigger"];
    let either = ParameterType::OneOf(vec![
        ParameterType::Id("building".into()),
        ParameterType::Id("technology".into()),
    ]);
    assert_eq!(
        triggers["choose"].parameters["ID"].required,
        Required::Always
    );
    assert_eq!(triggers["choose"].parameters["ID"].ty, either);
    assert_eq!(triggers["wrapper"].parameters["FORWARDED"].ty, either);
    assert_eq!(
        triggers["without_choice"].parameters["FORWARDED"].ty,
        ParameterType::Id("building".into())
    );
}

#[test]
fn only_simultaneously_reachable_parameter_uses_conflict() {
    let db = Database::default();
    let source = r#"
        choose = {
            [[TECH] has_technology = $ID$ ]
            [[!TECH] has_active_building = $ID$ ]
            [[TECH] [[ALSO] has_active_building = $ID$ ] ]
        }
    "#;
    let p = project(&db, &[(TRIGGERS, source)]);
    let errors = diagnostics(&db, p);
    assert_eq!(errors.len(), 2, "{errors:?}");
    assert_eq!(errors[0].location.range.start, source.find("$ID$").unwrap());
    assert_eq!(
        errors[1].location.range.start,
        source.rfind("$ID$").unwrap()
    );
    for (i, error) in errors.iter().enumerate() {
        assert_eq!(error.code, Code::ParameterConflict);
        assert_eq!(error.related, [errors[1 - i].location.clone()]);
    }
}

#[test]
fn an_ambiguous_library_id_cannot_be_resolved_by_another_library() {
    let db = Database::default();
    let library = |text| facts(&db, project(&db, &[(EFFECTS, text)])).into();
    let single = (
        "single".to_owned(),
        library("shared = { add_research_option = $TECH$ }"),
    );
    let duplicate = (
        "duplicate".to_owned(),
        library("shared = {} shared = { set_ship_flag = x }"),
    );
    let file = File::new(
        &db,
        EFFECTS.into(),
        "test = { shared = { TECH = $ID$ } }".into(),
    );
    for dependencies in [
        vec![single.clone(), duplicate.clone()],
        vec![duplicate, single],
    ] {
        let p = Project::builder("src/mod.pdx".into(), vec![file], pdx_rules::bundled())
            .dependencies(dependencies)
            .new(&db);
        let signature = &script_signatures(&db, p)["scripted_effect"]["test"];
        assert_eq!(signature.scope(This), &ScopeType::Unknown);
        assert_eq!(signature.parameters["ID"].ty, ParameterType::Unknown);
    }
}

#[test]
fn inferring_a_parameterized_link_does_not_add_speculative_event_callers() {
    let db = Database::default();
    let p = project(
        &db,
        &[
            (
                "events/test.txt",
                r#"
            country_event = { id = probe.1 hide_window = yes is_triggered_only = yes
                immediate = { country_event = { id = probe.2 } }
            }
            country_event = { id = probe.2 hide_window = yes is_triggered_only = yes }
        "#,
            ),
            (
                EFFECTS,
                r#"
            probe = {
                event_target:$WHO$ = {
                    country_event = { id = probe.2 }
                    root = { set_ship_flag = marked }
                }
            }
        "#,
            ),
        ],
    );
    let probe = &script_signatures(&db, p)["scripted_effect"]["probe"];
    assert_eq!(probe.scope(Root), &ScopeType::single("ship"));
    assert_eq!(pdx_analysis::known_event_from_count(&db, p), 1);
}

#[test]
fn repeated_conditional_calls_use_the_callee_signature_once_per_argument() {
    use std::fmt::Write;
    let db = Database::default();
    let mut source = String::from("grant_0 = { add_research_option = $ID$ }\n");
    for i in 1..=64 {
        let previous = i - 1;
        writeln!(
            source,
            r#"grant_{i} = {{
            [[SELECT] grant_{previous} = {{ ID = $ID$ }} ]
            [[!SELECT] grant_{previous} = {{ ID = $ID$ }} ]
        }}"#
        )
        .unwrap();
    }
    let p = project(&db, &[(EFFECTS, &source)]);
    let effects = &script_signatures(&db, p)["scripted_effect"];
    for signature in effects.values() {
        let id = &signature.parameters["ID"];
        assert_eq!(id.ty, ParameterType::Id("technology".into()));
        assert_eq!(id.required, Required::Always);
    }
}

#[test]
fn forwarding_a_choice_between_types_matches_a_library_call() {
    let db = Database::default();
    let choice = r#"
        choose = {
            [[TECH] has_technology = $ID$ ]
            [[!TECH] has_active_building = $ID$ ]
        }
    "#;
    let caller = "wrap = { choose = { TECH = yes ID = $ARG$ } has_technology = $ARG$ }";
    let local = project(
        &db,
        &[
            (TRIGGERS, choice),
            ("common/scripted_triggers/caller.txt", caller),
        ],
    );
    let imported = Project::builder(
        "mod.pdx".into(),
        vec![File::new(&db, TRIGGERS.into(), caller.into())],
        pdx_rules::bundled(),
    )
    .dependencies(vec![(
        "choice".into(),
        facts(&db, project(&db, &[(TRIGGERS, choice)])).into(),
    )])
    .new(&db);
    for p in [local, imported] {
        assert_eq!(
            script_signatures(&db, p)["scripted_trigger"]["wrap"].parameters["ARG"].ty,
            ParameterType::Id("technology".into())
        );
        assert!(diagnostics(&db, p).is_empty());
    }
}

#[test]
fn exclusive_alternatives_preserve_their_ids_and_shared_boolean_form() {
    let db = Database::default();
    let source = r#"
        probe = {
            [[BUILDING] has_building = $ID$ ]
            [[!BUILDING] has_district = $ID$ ]
        }
    "#;
    let p = project(&db, &[(TRIGGERS, source)]);
    assert_eq!(
        script_signatures(&db, p)["scripted_trigger"]["probe"].parameters["ID"].ty,
        ParameterType::OneOf(vec![
            ParameterType::Bool,
            ParameterType::Id("building".into()),
            ParameterType::Id("district".into()),
        ])
    );
    assert!(diagnostics(&db, p).is_empty());
}

#[test]
fn a_guarded_cycle_preserves_the_type_alternatives_of_each_script() {
    let db = Database::default();
    let source = r#"
        first = {
            has_technology = $X$
            [[PASS] second = { Y = $X$ } ]
        }
        second = {
            [[MODE] root = { has_active_building = $Y$ } ]
            [[!MODE] first = { X = $Y$ } ]
        }
    "#;
    let p = project(&db, &[(TRIGGERS, source)]);
    assert!(diagnostics(&db, p).is_empty(), "{:?}", diagnostics(&db, p));
    let signatures = &script_signatures(&db, p)["scripted_trigger"];
    let technology = ParameterType::Id("technology".into());
    assert_eq!(signatures["first"].parameters["X"].ty, technology);
    assert_eq!(
        signatures["second"].parameters["Y"].ty,
        ParameterType::OneOf(vec![ParameterType::Id("building".into()), technology])
    );
}

#[test]
fn written_contracts_control_calls_and_export_only_optionality() {
    let db = Database::default();
    let source = r#"
scripted_effect grant_resources<country>(ENERGY: float = 12345, MINERALS?: float) {
    add_resource = { energy = $ENERGY$ }
    [[MINERALS] add_resource = { minerals = $MINERALS$ } ]
}
scripted_effect paid<country>(NAME) { add_resource = { energy = $NAME|5$ } }
scripted_effect caller<country, root: planet>() {
    grant_resources = {}
    grant_resources = { ENERGY = yes }
    grant_resources = { MINERALS = no }
    root = { grant_resources = {} }
    paid = {}
}"#;
    let p = project(&db, &[("src/mod.pdx", source)]);
    let errors = diagnostics(&db, p);
    let actual: Vec<_> = errors
        .iter()
        .map(|d| (d.code, &source[d.location.range.clone()]))
        .collect();
    assert_eq!(
        actual,
        [
            (Code::InvalidArgument, "yes"),
            (Code::InvalidArgument, "no"),
            (Code::ScopeMismatch, "grant_resources"),
            (Code::MissingArgument, "paid"),
        ],
        "{errors:#?}"
    );
    assert_eq!(&source[errors[2].related[0].range.clone()], "country");
    let exported = facts(&db, p);
    assert!(!format!("{exported:?}").contains("12345"));
    let effects = &exported.script_signatures["scripted_effect"];
    assert_eq!(
        effects["paid"].parameters["NAME"],
        ScriptParameter {
            ty: ParameterType::Float,
            required: Required::Always
        }
    );
    for name in ["ENERGY", "MINERALS"] {
        assert_eq!(
            effects["grant_resources"].parameters[name],
            ScriptParameter {
                ty: ParameterType::Float,
                required: Required::Never
            }
        );
    }
}

#[test]
fn written_scopes_and_types_propagate_alongside_inferred_ones() {
    let db = Database::default();
    let source = r#"
scripted_trigger allowed<country | planet, from: system, prev: planet>(TECH, COUNT: int) {
    root = { has_technology = $TECH$ }
    has_country_flag = echo_$COUNT$
}
wrapper: scripted_trigger = { allowed = { TECH = $T$ COUNT = $N$ } }
scripted_trigger check<planet, from: system, prev: planet>() {
    allowed = { TECH = tech_a COUNT = 4 }
}
"#;
    let p = project(&db, &[("src/mod.pdx", source)]);
    let signatures = script_signatures(&db, p);
    for name in ["allowed", "wrapper"] {
        let sig = &signatures["scripted_trigger"][name];
        assert_eq!(
            sig.scope(This),
            &ScopeType::Types(["country".into(), "planet".into()].into())
        );
        assert_eq!(sig.scope(From(1)), &ScopeType::single("galactic_object"));
        assert_eq!(sig.scope(Prev(1)), &ScopeType::single("planet"));
        assert_eq!(sig.scope(Root), &ScopeType::single("country"));
    }
    let wrapper = &signatures["scripted_trigger"]["wrapper"];
    assert_eq!(
        wrapper.parameters["T"].ty,
        ParameterType::Id("technology".into())
    );
    assert_eq!(wrapper.parameters["N"].ty, ParameterType::Int);
    let errors = diagnostics(&db, p);
    assert_eq!(errors.len(), 1, "{errors:#?}");
    assert_eq!(errors[0].code, Code::ScopeMismatch);
    assert_eq!(
        &source[errors[0].location.range.clone()],
        "has_country_flag"
    );
}

#[test]
fn written_parameter_problems_do_not_need_a_caller() {
    let db = Database::default();
    let source = r#"
scripted_effect bad<country | planet>(AMOUNT: bool, OTHER: float = "high", EMPTY, INFERRED = yes) {
    add_resource = { energy = $AMOUNT$ minerals = $OTHER$ food = $INFERRED$ }
    [[MISSING] log = "test" ]
}"#;
    let p = project(&db, &[("src/mod.pdx", source)]);
    let errors = diagnostics(&db, p);
    let actual: Vec<_> = errors
        .iter()
        .map(|d| (d.code, d.severity, &source[d.location.range.clone()]))
        .collect();
    use Severity::*;
    let expected = [
        (Code::ScopeMismatch, Error, "add_resource"),
        (Code::ParameterConflict, Error, "AMOUNT: bool"),
        (Code::ParameterConflict, Error, "$AMOUNT$"),
        (Code::UndeclaredParameter, Error, "MISSING"),
        (Code::UnusedParameter, Warning, "EMPTY"),
        (Code::InvalidValue, Error, "\"high\""),
        (Code::InvalidValue, Error, "yes"),
    ];
    for issue in expected {
        assert!(actual.contains(&issue), "{issue:?} missing from {actual:?}");
    }
    assert_eq!(actual.len(), expected.len());
}

#[test]
fn written_scope_parameter_is_checked_even_when_its_use_only_needs_a_token() {
    let db = Database::default();
    let source = r#"
scripted_effect move_to<country>(WHERE: scope<planet>) {
    $WHERE$ = { log = "hello" }
}
scripted_effect caller<country, root: planet>() {
    move_to = { WHERE = root }
    move_to = { WHERE = this }
}"#;
    let p = project(&db, &[("src/mod.pdx", source)]);
    let errors = diagnostics(&db, p);
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(errors[0].code, Code::InvalidArgument);
    assert_eq!(&source[errors[0].location.range.clone()], "this");
}

#[test]
fn written_defaults_apply_to_local_selectors_only() {
    let db = Database::default();
    let source = r#"
scripted_effect select_home<country>(WHERE: scope<colony> = capital_scope, ACTION) {
    $WHERE$ = { $ACTION$ }
}
scripted_effect caller<country>() {
    select_home = { ACTION = "set_country_flag = bad" }
}"#;
    let p = project(&db, &[("src/mod.pdx", source)]);
    let errors = diagnostics(&db, p);
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(errors[0].code, Code::ScopeMismatch);
    assert_eq!(
        &source[errors[0].location.range.clone()],
        "set_country_flag"
    );
    assert!(!format!("{:?}", facts(&db, p)).contains("capital_scope"));
}

#[test]
fn written_script_parameters_must_accept_the_insertion_scope() {
    let db = Database::default();
    let source = r#"
scripted_effect run<country>(ACTION: effect<planet>) { $ACTION$ }
scripted_trigger enabled<country>(CONDITION: trigger<country | planet>) { $CONDITION$ }
"#;
    let p = project(&db, &[("src/mod.pdx", source)]);
    let errors = diagnostics(&db, p);
    assert_eq!(errors.len(), 2, "{errors:?}");
    assert!(errors.iter().all(|d| d.code == Code::ParameterConflict));
    assert_eq!(&source[errors[1].location.range.clone()], "$ACTION$");
}

#[test]
fn written_union_checks_only_reachable_branches() {
    let db = Database::default();
    let source = r#"
scripted_effect country_only<country>() { add_resource = { energy = 5 } }
scripted_effect grant<country | planet>() {
    if = { limit = { is_scope_type = country } country_only = yes add_resource = { energy = 5 } }
    else = { set_planet_flag = seen }
    set_country_flag = bad
}"#;
    let p = project(&db, &[("src/mod.pdx", source)]);
    let errors = diagnostics(&db, p);
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(
        &source[errors[0].location.range.clone()],
        "set_country_flag"
    );
}

#[test]
fn written_types_restrict_native_fallbacks_and_inactive_arguments() {
    let db = Database::default();
    let source = r#"
scripted_effect resize<planet>(N?: int) { set_planet_size = $N|0.5$ }
scripted_effect change<planet>(SIZE: float) { set_planet_size = $SIZE$ }
scripted_effect optional<planet>(ON: bool, TARGET: scope<country>) {
    [[ON] $TARGET$ = { set_country_flag = seen } ]
}
scripted_effect caller<planet>() { optional = { ON = no TARGET = this } }
"#;
    let p = project(&db, &[("src/mod.pdx", source)]);
    let issues: Vec<_> = diagnostics(&db, p)
        .iter()
        .map(|d| (d.code, &source[d.location.range.clone()]))
        .collect();
    for issue in [
        (Code::ParameterConflict, "SIZE: float"),
        (Code::ParameterConflict, "$SIZE$"),
        (Code::InvalidArgument, "this"),
        (Code::InvalidValue, "0.5"),
    ] {
        assert!(issues.contains(&issue), "{issue:?} missing from {issues:?}");
    }
}

#[test]
fn written_scope_defaults_follow_the_selector_context() {
    let db = Database::default();
    let source = r#"
scripted_effect visit<country>(HOME: scope<colony> = this, OTHER: scope<colony> = capital_scope) {
    capital_scope = { $HOME$ = { log = "here" } $OTHER$ = { log = "there" } }
}"#;
    let p = project(&db, &[("src/mod.pdx", source)]);
    let errors = diagnostics(&db, p);
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(&source[errors[0].location.range.clone()], "capital_scope");
}

#[test]
fn written_script_slots_restrict_the_enclosing_call() {
    let db = Database::default();
    let source = r#"
scripted_effect run(ACTION: effect<planet, from: country>) { $ACTION$ }
scripted_effect caller<planet, from: planet>() { run = { ACTION = "set_planet_flag = ok" } }
"#;
    let p = project(&db, &[("src/mod.pdx", source)]);
    let sig = &script_signatures(&db, p)["scripted_effect"]["run"];
    assert_eq!(sig.scope(This), &ScopeType::single("planet"));
    assert_eq!(sig.scope(From(1)), &ScopeType::single("country"));
    let errors = diagnostics(&db, p);
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(errors[0].code, Code::ScopeMismatch);
    assert_eq!(&source[errors[0].location.range.clone()], "run");
}

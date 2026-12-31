use pdx_analysis::{
    Argument, Code, Database, File, Project, Setter, Severity, diagnostics, facts, value_sets,
};

const TRIGGERS: &str = "common/scripted_triggers/probe.txt";
const EFFECTS: &str = "common/scripted_effects/probe.txt";
const START: (&str, &str) = (
    "common/on_actions/start.txt",
    "on_game_start_country = { events = { test.1 } }",
);
const EVENTS: &str = "events/probe.txt";
const MARK: &str = "probe_mark = { set_country_flag = $BUILDING$_can_build }";
const READ: &str = "probe_read = { has_country_flag = affluence_emporium_can_build }";

fn project(db: &Database, files: &[(&str, &str)]) -> Project {
    let files = files
        .iter()
        .map(|(path, source)| File::new(db, (*path).into(), (*source).into()))
        .collect();
    Project::builder("src/mod.pdx".into(), files, pdx_rules::bundled())
        .complete(true)
        .new(db)
}

fn event(body: &str) -> String {
    format!("country_event = {{ id = test.1 is_triggered_only = yes hide_window = yes {body} }}")
}

#[test]
fn a_call_supplies_a_setter_across_files_until_the_call_is_removed() {
    let mut db = Database::default();
    let source = event("immediate = { probe_mark = { BUILDING = affluence_emporium } }");
    let p = project(&db, &[(TRIGGERS, READ), (EVENTS, &source), (EFFECTS, MARK)]);
    let file = p.files(&db)[1];
    assert!(diagnostics(&db, p).is_empty(), "{:?}", diagnostics(&db, p));
    assert!(value_sets(&db, p)["country_flag"].contains("affluence_emporium_can_build"));
    file.set_text(&mut db).to(event("").into());
    let errors = diagnostics(&db, p);
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(errors[0].code, Code::UnknownReference);
    assert_eq!(errors[0].location.path.to_str(), Some(TRIGGERS));
    assert_eq!(
        errors[0].arguments[0],
        Argument::Id("affluence_emporium_can_build".into())
    );
    file.set_text(&mut db).to(source.into());
    assert!(diagnostics(&db, p).is_empty());
}

#[test]
fn a_constructed_technology_is_checked_once_per_argument_with_its_body_use() {
    let mut db = Database::default();
    let trigger = "probe_tech = { has_technology = tech_$TIER$ has_technology = tech_$TIER$ }";
    let caller = event(
        "trigger = { probe_tech = { TIER = 1 } probe_tech = { TIER = 9z } probe_tech = { TIER = 9z } }",
    );
    let library = project(&db, &[("common/technology/test.txt", "tech_1 = {}")]);
    let p = project(&db, &[(TRIGGERS, trigger), (EVENTS, &caller)]);
    let base = facts(&db, library);
    p.set_vanilla(&mut db).to(Some(base.into()));
    let errors = diagnostics(&db, p);
    assert_eq!(errors.len(), 2, "{errors:?}");
    for (error, (pos, _)) in errors.iter().zip(caller.match_indices("9z")) {
        assert_eq!(error.code, Code::UnknownReference);
        assert_eq!(error.severity, Severity::Error);
        assert_eq!(error.location.path.to_str(), Some(EVENTS));
        assert_eq!(error.location.range, pos..pos + 2);
        assert_eq!(error.arguments[0], Argument::Id("tech_9z".into()));
        assert_eq!(
            error.arguments[1],
            Argument::ExpectedKind("technology".into())
        );
        assert_eq!(error.related[0].path.to_str(), Some(TRIGGERS));
        assert_eq!(&trigger[error.related[0].range.clone()], "tech_$TIER$");
    }
}

#[test]
fn constructed_commands_use_the_body_scope_and_the_selected_alias() {
    let db = Database::default();
    let triggers = r#"
        is_pacifist = { is_ai = no }
        probe_ethic = { is_$ARG1$ = yes }
        on_capital = { capital_scope = { is_$ARG1$ = yes } }
    "#;
    let effects = "write_flag = { set_$KIND$_flag = sample }";
    let caller = event(
        r#"
        trigger = {
            probe_ethic = { ARG1 = pacifist }
            probe_ethic = { ARG1 = missing_name }
            on_capital = { ARG1 = pacifist }
            has_country_flag = sample
        }
        immediate = {
            write_flag = { KIND = country }
            write_flag = { KIND = ship }
        }
    "#,
    );
    let p = project(
        &db,
        &[(TRIGGERS, triggers), (EFFECTS, effects), (EVENTS, &caller)],
    );
    let errors = diagnostics(&db, p);
    let actual: Vec<_> = errors
        .iter()
        .map(|e| (e.code, &caller[e.location.range.clone()]))
        .collect();
    assert_eq!(
        actual,
        [
            (Code::UnknownReference, "missing_name"),
            (Code::ScopeMismatch, "pacifist"),
            (Code::ScopeMismatch, "ship"),
        ],
        "{errors:?}"
    );
    assert_eq!(
        errors[0].arguments[0],
        Argument::Id("is_missing_name".into())
    );
    assert!(
        errors[1]
            .arguments
            .contains(&Argument::ScopeType("colony".into()))
    );
    assert_eq!(&triggers[errors[1].related[0].range.clone()], "is_$ARG1$");
    assert_eq!(
        &effects[errors[2].related[0].range.clone()],
        "set_$KIND$_flag"
    );
}

#[test]
fn forwarding_composes_patterns_across_library_boundaries_and_stops_at_a_cycle() {
    let mut db = Database::default();
    let leaf = "probe_mark = { set_country_flag = $BUILDING$_can_build }";
    let wrapper = "relay = { probe_mark = { BUILDING = $PREFIX$_emporium } }";
    let source = event("immediate = { relay = { PREFIX = affluence } }");
    for split in 0..=2 {
        let scripts = [leaf, wrapper];
        let library = project(&db, &[(EFFECTS, &scripts[..split].join("\n"))]);
        let local = scripts[split..].join("\n");
        let p = project(
            &db,
            &[(TRIGGERS, READ), (EFFECTS, &local), (EVENTS, &source)],
        );
        let base = facts(&db, library);
        p.set_vanilla(&mut db).to(Some(base.into()));
        assert!(
            diagnostics(&db, p).is_empty(),
            "split {split}: {:?}",
            diagnostics(&db, p)
        );
        assert!(value_sets(&db, p)["country_flag"].contains("affluence_emporium_can_build"));
    }

    let cycle = r#"
        a = { b = { FLAG = $X$ } }
        b = { a = { X = again_$FLAG$ } set_country_flag = $FLAG$ }
        use_it = { a = { X = chosen } }
    "#;
    let p = project(&db, &[(EFFECTS, cycle)]);
    assert_eq!(value_sets(&db, p)["country_flag"], ["chosen".into()].into());
}

#[test]
fn whole_names_and_fragments_are_checked_at_the_outer_argument_only() {
    let db = Database::default();
    let triggers = r#"
        check_flag = { has_country_flag = $FLAG$ }
        forward = { check_flag = { FLAG = chosen_$NAME$ } }
        relay = { forward = { NAME = $OUTER$ } }
    "#;
    let caller = event("trigger = { relay = { OUTER = baol } check_flag = { FLAG = other } }");
    let p = project(&db, &[(TRIGGERS, triggers), (EVENTS, &caller)]);
    let errors = diagnostics(&db, p);
    assert_eq!(errors.len(), 2, "{errors:?}");
    for (error, (value, id)) in errors
        .iter()
        .zip([("baol", "chosen_baol"), ("other", "other")])
    {
        assert_eq!(error.code, Code::UnknownReference);
        assert_eq!(error.severity, Severity::Warning);
        assert_eq!(error.location.path.to_str(), Some(EVENTS));
        assert_eq!(&caller[error.location.range.clone()], value);
        assert_eq!(error.arguments[0], Argument::Id(id.into()));
        assert_eq!(&triggers[error.related[0].range.clone()], "$FLAG$");
    }
}

#[test]
fn optional_names_fallbacks_and_dynamic_flag_families_are_independent() {
    let db = Database::default();
    let effects = r#"
        mark = {
            [[ENABLE] set_country_flag = $NAME$_only ]
            [[!ENABLE] set_country_flag = $NAME$_other ]
            set_country_flag = prefix_$NAME$_$SUFFIX|default$@root
            set_country_flag = seeds_planted_by@$OWNER$
        }
        caller = { mark = { NAME = x ENABLE = no OWNER = root } }
    "#;
    let triggers = "check_flags = { has_country_flag = x_only has_country_flag = prefix_x_default@prev has_country_flag = seeds_planted_by@root }";
    let p = project(&db, &[(EFFECTS, effects), (TRIGGERS, triggers)]);
    let errors = diagnostics(&db, p);
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(errors[0].arguments[0], Argument::Id("x_only".into()));
    assert!(value_sets(&db, p)["country_flag"].contains("x_other"));
}

#[test]
fn a_parameterized_weight_keeps_the_calls_in_its_effect_block() {
    let db = Database::default();
    let effects = r#"
        bestow = { set_country_flag = bestow_$MODIFIER$ }
        roll = { random_list = {
            $GOOD$ = { random_list = { 1 = { bestow = { MODIFIER = happy } } } }
            $BAD$ = { bestow = { MODIFIER = sad } }
        } }
        caller = { roll = { GOOD = 70 BAD = 30 } }
    "#;
    let p = project(&db, &[(EFFECTS, effects)]);
    assert_eq!(
        value_sets(&db, p)["country_flag"],
        ["bestow_happy".into(), "bestow_sad".into()].into()
    );
}

#[test]
fn a_generated_global_target_is_visible_to_local_reads_with_its_saved_scope() {
    let db = Database::default();
    let effects = r#"
        mark = { capital_scope = { save_global_event_target_as = capital_$KEY$ } }
        relay = { mark = { KEY = $NAME$ } }
    "#;
    let source = event(
        r#"
        immediate = { relay = { NAME = one } }
        trigger = {
            event_target:capital_one = { is_capital = yes is_ai = no }
            exists = event_target:capital_two
        }
    "#,
    );
    let p = project(&db, &[START, (EVENTS, &source), (EFFECTS, effects)]);
    let errors = diagnostics(&db, p);
    assert_eq!(errors.len(), 2, "{errors:?}");
    assert_eq!(errors[0].code, Code::ScopeMismatch);
    assert_eq!(&source[errors[0].location.range.clone()], "is_ai");
    assert_eq!(errors[1].arguments[0], Argument::Id("capital_two".into()));
    let base = facts(&db, p);
    assert!(base.event_targets["capital_one"][0].global);
    assert_eq!(
        base.event_targets["capital_one"][0].scope,
        pdx_analysis::scope::ScopeType::single("colony")
    );
}

#[test]
fn a_different_inline_expansion_cannot_supply_a_missing_setter() {
    let db = Database::default();
    let effects = r#"
        clone_ship = { set_country_flag = vat_$VAT$_$SHIP$ }
        start = {
            inline_script = { script = first VAT = 01 }
            inline_script = { script = rest VAT = 02 }
            clear = { VAT = 02 }
        }
        clear = { remove_country_flag = vat_$VAT$_special }
    "#;
    let p = project(
        &db,
        &[
            (EFFECTS, effects),
            (
                "common/inline_scripts/first.txt",
                "clone_ship = { VAT = $VAT$ SHIP = special }",
            ),
            (
                "common/inline_scripts/rest.txt",
                "clone_ship = { VAT = $VAT$ SHIP = ordinary }",
            ),
        ],
    );
    let errors = diagnostics(&db, p);
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(
        errors[0].arguments[0],
        Argument::Id("vat_02_special".into())
    );
    assert_eq!(&effects[errors[0].location.range.clone()], "02");
}

#[test]
fn facts_keep_name_fragments_but_no_script_defaults_or_source_locations() {
    let mut db = Database::default();
    let effects = r#"
        mark = {
            set_country_flag = prefix_$NAME$_$SUFFIX|private_fallback$
            log = "private message $NAME$"
            $ACTION$
        }
        wrapper = { mark = { NAME = $KEY$ ACTION = "log = private_action" } }
    "#;
    let game = project(&db, &[(EFFECTS, effects)]);
    let base = facts(&db, game);
    let templates = format!("{:?}", base.script_name_templates);
    assert!(templates.contains("prefix_"), "{templates}");
    assert!(!templates.contains("private"), "{templates}");
    assert!(!templates.contains(EFFECTS), "{templates}");
    let caller = event(
        r#"immediate = {
        mark = { NAME = one SUFFIX = ok ACTION = "log = test" }
        wrapper = { KEY = two }
    }"#,
    );
    let p = project(&db, &[(EVENTS, &caller)]);
    p.set_vanilla(&mut db).to(Some(base.into()));
    assert_eq!(
        value_sets(&db, p)["country_flag"],
        ["prefix_one_ok".into()].into()
    );
}

#[test]
fn a_library_use_names_the_provider_instead_of_an_inaccessible_location() {
    let mut db = Database::default();
    let script = "probe = { has_technology = tech_$ID$ }";
    let game = project(&db, &[(TRIGGERS, script)]);
    let base = facts(&db, game);
    let caller = event("trigger = { probe = { ID = bad } }");
    let p = project(&db, &[(EVENTS, &caller)]);
    p.set_vanilla(&mut db).to(Some(base.into()));
    let errors = diagnostics(&db, p);
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert!(errors[0].related.is_empty());
    assert!(
        errors[0]
            .arguments
            .contains(&Argument::Library("vanilla".into()))
    );
    assert_eq!(&caller[errors[0].location.range.clone()], "bad");
    assert_eq!(pdx_analysis::vanilla_template_calls(&db, p), 1);
}

#[test]
fn dynamic_flag_owners_and_constructed_target_reads_use_their_own_checks() {
    let db = Database::default();
    let effects =
        "mark = { set_country_flag = seeded@$OWNER$ save_event_target_as = source_$NUM$ }";
    let triggers = r#"
        read = {
            has_country_flag = seeded@$OWNER$
            exists = event_target:source_$NUM$
            event_target:source_$NUM$ = { is_ai = yes }
        }
    "#;
    let caller = event(
        r#"
        immediate = { mark = { OWNER = root NUM = 1 }
        if = { limit = {
            read = { OWNER = prev NUM = 1 }
            read = { OWNER = root.invalid_link NUM = 2 }
        } } }
    "#,
    );
    let p = project(
        &db,
        &[
            START,
            (EFFECTS, effects),
            (TRIGGERS, triggers),
            (EVENTS, &caller),
        ],
    );
    let errors = diagnostics(&db, p);
    assert_eq!(errors.len(), 2, "{errors:?}");
    assert!(errors.iter().any(|e| e.code == Code::UnknownReference
        && e.arguments[0] == Argument::Id("source_2".into())
        && &caller[e.location.range.clone()] == "2"));
    assert!(errors.iter().any(|e| e.code == Code::InvalidArgument
        && &caller[e.location.range.clone()] == "root.invalid_link"));
}

#[test]
fn a_clear_keeps_the_complete_variable_name_before_the_scope_suffix() {
    let db = Database::default();
    let effects = r#"
        set_amount = { set_variable = { which = amount_$WHAT$@from value = 1 } }
        clear_amount = {
            clear_variable = amount_$WHAT$@root
            clear_variable = root.amount_$WHAT$@from
        }
        run = { set_amount = { WHAT = energy } clear_amount = { WHAT = energy } }
    "#;
    let p = project(&db, &[(EFFECTS, effects)]);
    let errors = diagnostics(&db, p);
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(
        errors[0].arguments[0],
        Argument::Id("root.amount_energy".into())
    );
    assert_eq!(errors[0].severity, Severity::Warning);
}

#[test]
fn a_switch_can_build_a_trigger_name_in_the_body_scope() {
    let db = Database::default();
    let effects = "probe = { switch = { trigger = has_$TYPE$_flag example = {} } }";
    let caller = event(
        "immediate = { probe = { TYPE = country } probe = { TYPE = ship } probe = { TYPE = bogus } }",
    );
    let p = project(&db, &[(EFFECTS, effects), (EVENTS, &caller)]);
    let errors = diagnostics(&db, p);
    assert_eq!(errors.len(), 2, "{errors:?}");
    assert_eq!(errors[0].code, Code::ScopeMismatch);
    assert_eq!(&caller[errors[0].location.range.clone()], "ship");
    assert_eq!(errors[1].code, Code::UnknownReference);
    assert_eq!(
        errors[1].arguments[0],
        Argument::Id("has_bogus_flag".into())
    );
}

#[test]
fn inline_forwarding_reports_each_physical_argument_once() {
    let db = Database::default();
    let caller = event(
        r#"trigger = {
        inline_script = { script = two ID = bad }
        inline_script = { script = two ID = bad }
    }"#,
    );
    let p = project(
        &db,
        &[
            (TRIGGERS, "check_tier = { has_technology = tech_$TIER$ }"),
            (EVENTS, &caller),
            (
                "common/inline_scripts/two.txt",
                "check_tier = { TIER = $ID$ } check_tier = { TIER = $ID$ }",
            ),
        ],
    );
    let errors = diagnostics(&db, p);
    assert_eq!(errors.len(), 2, "{errors:?}");
    for (error, (pos, _)) in errors.iter().zip(caller.match_indices("bad")) {
        assert_eq!(error.location.path.to_str(), Some(EVENTS), "{errors:?}");
        assert_eq!(error.location.range, pos..pos + 3);
        assert!(
            error
                .related
                .iter()
                .any(|site| site.path.to_str() == Some(TRIGGERS))
        );
    }
}

#[test]
fn an_inactive_guard_does_not_invoke_a_literal_nested_setter() {
    let mut db = Database::default();
    let effects = r#"
        mark = { set_country_flag = flag_$ID$ }
        relay = { [[ENABLE] mark = { ID = a } ] }
        caller = { relay = { ENABLE = no } }
    "#;
    let p = project(&db, &[(EFFECTS, effects)]);
    assert!(value_sets(&db, p).is_empty());
    let file = p.files(&db)[0];
    file.set_text(&mut db)
        .to(effects.replace("ENABLE = no", "ENABLE = yes").into());
    assert!(value_sets(&db, p)["country_flag"].contains("flag_a"));
}

#[test]
fn a_distinct_path_through_a_cycle_can_still_reach_a_setter() {
    let db = Database::default();
    let effects = r#"
        leaf = { set_country_flag = flag_$N$ }
        b = { leaf = { N = $N$ } q = { N = extra_$N$ } }
        x = { leaf = { N = $N$ } }
        q = { b = { N = $N$ } x = { N = $N$ } }
        caller = { b = { N = mark } }
    "#;
    let p = project(&db, &[(EFFECTS, effects)]);
    assert_eq!(
        value_sets(&db, p)["country_flag"],
        ["flag_mark".into(), "flag_extra_mark".into()].into()
    );
}

#[test]
fn computed_commands_use_the_scope_supplied_by_another_argument() {
    let db = Database::default();
    let triggers = "probe = { $WHERE$ = { is_$TEST$ = yes } }";
    let caller = event(
        "trigger = { probe = { WHERE = root TEST = ai } probe = { WHERE = capital_scope TEST = ai } }",
    );
    let p = project(&db, &[(TRIGGERS, triggers), (EVENTS, &caller)]);
    let errors = diagnostics(&db, p);
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(errors[0].code, Code::ScopeMismatch);
    assert_eq!(errors[0].location.range.start, caller.rfind("ai").unwrap());
    assert!(
        errors[0]
            .arguments
            .contains(&Argument::ScopeType("colony".into()))
    );
}

#[test]
fn computed_commands_forward_only_name_arguments_to_the_selected_script() {
    let mut db = Database::default();
    let effects = r#"
        mark_flag = { set_country_flag = flag_$ID$ }
        mark_other = { set_country_flag = other_$ID$ }
        relay = { mark_$KIND$ = { ID = $NAME$ } }
    "#;
    let caller = event("immediate = { relay = { KIND = flag NAME = a } }");
    for imported in [false, true] {
        let p = if imported {
            let base = facts(&db, project(&db, &[(EFFECTS, effects)]));
            let p = project(&db, &[(EVENTS, &caller)]);
            p.set_vanilla(&mut db).to(Some(base.into()));
            p
        } else {
            project(&db, &[(EFFECTS, effects), (EVENTS, &caller)])
        };
        assert_eq!(value_sets(&db, p)["country_flag"], ["flag_a".into()].into());
    }
}

#[test]
fn a_computed_global_save_contributes_to_the_target_index() {
    let db = Database::default();
    let effects = "mark = { save_$KIND$_event_target_as = target_$ID$ }";
    let caller = event(
        "immediate = { mark = { KIND = global ID = a } } trigger = { exists = event_target:target_a }",
    );
    let p = project(&db, &[(EFFECTS, effects), (EVENTS, &caller)]);
    assert!(diagnostics(&db, p).is_empty(), "{:?}", diagnostics(&db, p));
    let base = facts(&db, p);
    assert!(base.event_targets["target_a"][0].global);
    assert_eq!(
        base.event_targets["target_a"][0].scope,
        pdx_analysis::scope::ScopeType::single("country")
    );
}

#[test]
fn a_library_wrapper_uses_the_mods_definition_of_a_nested_effect() {
    let mut db = Database::default();
    let effects = r#"
        mark = { set_country_flag = old_$ID$ }
        relay = { mark = { ID = $N$ } }
    "#;
    let base = facts(&db, project(&db, &[(EFFECTS, effects)]));
    let caller = event("immediate = { relay = { N = a } }");
    let p = project(
        &db,
        &[
            (EFFECTS, "mark = { set_country_flag = new_$ID$ }"),
            (EVENTS, &caller),
        ],
    );
    p.set_vanilla(&mut db).to(Some(base.into()));
    assert_eq!(value_sets(&db, p)["country_flag"], ["new_a".into()].into());
    let file = p.files(&db)[0];
    file.set_text(&mut db).to("".into());
    assert_eq!(value_sets(&db, p)["country_flag"], ["old_a".into()].into());
}

#[test]
fn a_whole_id_of_a_different_kind_is_not_covered_by_the_signature() {
    let db = Database::default();
    let triggers = r#"
        leaf_perk = { has_ascension_perk = $ID$ }
        relay = { has_technology = $NAME$ leaf_$KIND$ = { ID = $NAME$ } }
    "#;
    let caller = event("trigger = { relay = { KIND = perk NAME = tech_a } }");
    let p = project(
        &db,
        &[
            (TRIGGERS, triggers),
            (EVENTS, &caller),
            ("common/technology/test.txt", "tech_a = {}"),
        ],
    );
    let errors: Vec<_> = diagnostics(&db, p)
        .iter()
        .filter(|e| e.location.path.to_str() == Some(EVENTS))
        .collect();
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(errors[0].code, Code::UnknownReference);
    assert!(
        errors[0]
            .arguments
            .contains(&Argument::ExpectedKind("ascension_perk".into()))
    );
    assert_eq!(&caller[errors[0].location.range.clone()], "tech_a");
}

#[test]
fn nested_selector_arguments_are_relative_to_the_previous_block() {
    let mut db = Database::default();
    let triggers = r#"
        probe = { $OUTER$ = { $INNER$ = { is_$TEST$ = yes } } }
        relay = { probe = { OUTER = $FIRST$ INNER = $SECOND$ TEST = $NAME$ } }
    "#;
    let caller = event(
        "trigger = {
        relay = { FIRST = capital_scope SECOND = prev NAME = ai }
        relay = { FIRST = capital_scope SECOND = this NAME = ai }
    }",
    );
    let base = facts(&db, project(&db, &[(TRIGGERS, triggers)]));
    let p = project(&db, &[(EVENTS, &caller)]);
    p.set_vanilla(&mut db).to(Some(base.into()));
    let errors = diagnostics(&db, p);
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(errors[0].code, Code::ScopeMismatch);
    assert_eq!(errors[0].location.range.start, caller.rfind("ai").unwrap());
    assert!(
        errors[0]
            .arguments
            .contains(&Argument::ScopeType("colony".into()))
    );
}

#[test]
fn a_forwarded_argument_region_is_selected_by_the_outer_call() {
    let db = Database::default();
    let effects = r#"
        mark = { set_country_flag = flag_$ID$ }
        relay = { mark = { [[ON] ID = $NAME$ ] } }
        run = { relay = { ON = yes NAME = a } relay = { ON = no NAME = b } }
    "#;
    let p = project(&db, &[(EFFECTS, effects)]);
    assert_eq!(value_sets(&db, p)["country_flag"], ["flag_a".into()].into());
}

#[test]
fn computed_flag_commands_check_the_owner_independently_of_the_family() {
    let db = Database::default();
    let triggers = "probe = { has_$KIND$_flag = seeded@$OWNER$ }";
    let caller = event(
        "trigger = {
        probe = { KIND = country OWNER = root }
        probe = { KIND = country OWNER = root.invalid_link }
    } immediate = { set_country_flag = seeded }",
    );
    let p = project(&db, &[(TRIGGERS, triggers), (EVENTS, &caller)]);
    let errors = diagnostics(&db, p);
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(errors[0].code, Code::InvalidArgument);
    assert_eq!(
        &caller[errors[0].location.range.clone()],
        "root.invalid_link"
    );
}

#[test]
fn a_guarded_forward_keeps_name_inputs_and_discards_unrelated_script() {
    let mut db = Database::default();
    let effects = r#"
        mark = {
            [[ON] [[ID] set_country_flag = flag_$ID$ ] ]
            $ACTION$
        }
        relay = {
            mark = {
                ON = private_enabled
                [[ENABLE] ID = $N$ ]
                ACTION = { log = private_action }
            }
        }
    "#;
    let caller = event(
        "immediate = {
        relay = { ENABLE = yes N = one }
        relay = { ENABLE = no N = two }
        relay = { ENABLE = yes N = no }
    }",
    );
    let base = facts(&db, project(&db, &[(EFFECTS, effects)]));
    let exported = format!("{:?}", base.script_name_templates);
    assert!(!exported.contains("private"), "{exported}");
    let local = project(&db, &[(EFFECTS, effects), (EVENTS, &caller)]);
    let imported = project(&db, &[(EVENTS, &caller)]);
    imported.set_vanilla(&mut db).to(Some(base.into()));
    for p in [local, imported] {
        assert_eq!(
            value_sets(&db, p).get("country_flag"),
            Some(&["flag_one".into()].into())
        );
    }
}

#[test]
fn a_wrapper_can_choose_between_two_guarded_arguments_for_one_name() {
    let db = Database::default();
    let effects = r#"
        mark = { set_country_flag = flag_$ID$ }
        relay = { mark = { [[LEFT] ID = first_$N$ ] [[!LEFT] ID = second_$N$ ] } }
        run = { relay = { LEFT = yes N = a } relay = { LEFT = no N = b } }
    "#;
    let p = project(&db, &[(EFFECTS, effects)]);
    assert_eq!(
        value_sets(&db, p).get("country_flag"),
        Some(&["flag_first_a".into(), "flag_second_b".into()].into())
    );
}

#[test]
fn repeated_fragments_do_not_exhaust_the_other_names_in_a_wrapper() {
    use std::fmt::Write;
    let db = Database::default();
    let mut source =
        String::from("mark_0 = { set_country_flag = big_$N$ set_country_flag = ok_$X$ }\n");
    for level in 1..=32 {
        let prior = level - 1;
        writeln!(
            source,
            "mark_{level} = {{ mark_{prior} = {{ N = $N$$N$ X = $X$ }} }}"
        )
        .unwrap();
    }
    source.push_str("run = { mark_32 = { N = z X = small } }");
    let p = project(&db, &[(EFFECTS, &source)]);
    assert_eq!(
        value_sets(&db, p)["country_flag"],
        ["ok_small".into()].into()
    );
}

#[test]
fn a_flag_owner_that_names_a_saved_target_requires_a_matching_save() {
    let db = Database::default();
    let effects = "mark = { set_country_flag = seeded@$OWNER$ }";
    let caller = event(
        "immediate = { save_event_target_as = known
        mark = { OWNER = event_target:known }
        mark = { OWNER = event_target:absent }
    }",
    );
    let p = project(&db, &[START, (EFFECTS, effects), (EVENTS, &caller)]);
    let errors = diagnostics(&db, p);
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(errors[0].code, Code::UnknownReference);
    assert_eq!(errors[0].arguments[0], Argument::Id("absent".into()));
    assert_eq!(
        &caller[errors[0].location.range.clone()],
        "event_target:absent"
    );
    assert_eq!(
        &effects[errors[0].related[0].range.clone()],
        "seeded@$OWNER$"
    );
}

#[test]
fn a_scripted_setter_must_match_the_declared_flag_kind() {
    let db = Database::default();
    let source = event("immediate = { probe_mark = { BUILDING = affluence_emporium } }");
    let p = project(
        &db,
        &[
            ("src/mod.pdx", "planet_flag = affluence_emporium_can_build"),
            (EVENTS, &source),
            (EFFECTS, MARK),
        ],
    );
    let errors = diagnostics(&db, p);
    assert_eq!(errors.len(), 1, "{errors:?}");
    let error = &errors[0];
    assert_eq!(error.code, Code::FlagKindMismatch);
    assert_eq!(&source[error.location.range.clone()], "affluence_emporium");
    assert_eq!(error.related[0].path.to_str(), Some("src/mod.pdx"));
}

#[test]
fn plain_callers_inherit_event_defaults_but_cannot_supply_private_names() {
    let db = Database::default();
    let module = r#"
        signal: country_event = { id = probe.1 hide_window = yes is_triggered_only = yes }
        scripted_effect check_story<country>(WHICH: event = signal) {
            if = { limit = { has_active_event = { $WHICH$ } } }
        }
        fire: scripted_effect = { country_event = { id = $WHICH|signal$ } }
    "#;
    let caller =
        event("immediate = { check_story = yes fire = yes check_story = { WHICH = probe.1 } }");
    let p = project(&db, &[("src/mod.pdx", module), (EVENTS, &caller)]);
    assert_eq!(diagnostics(&db, p), &[]);

    let invalid = event("immediate = { check_story = { WHICH = signal } }");
    let p = project(&db, &[("src/mod.pdx", module), (EVENTS, &invalid)]);
    let errors = diagnostics(&db, p);
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(errors[0].code, Code::InvalidArgument);
    assert_eq!(&invalid[errors[0].location.range.clone()], "signal");
}

#[test]
fn guarded_event_bindings_use_the_providers_game_id() {
    let mut db = Database::default();
    let module = r#"
        signal: country_event = { id = probe.1 hide_window = yes is_triggered_only = yes }
        fire: scripted_effect = { country_event = { id = $WHICH$ } }
        mark: scripted_effect = { set_country_flag = $FLAG$ }
        start: scripted_effect = { [[ENABLED] fire = { WHICH = signal } mark = { FLAG = signal } ] }
    "#;
    let caller = event("immediate = { start = { ENABLED = yes } }");
    let provider = project(&db, &[("src/mod.pdx", module)]);
    assert_eq!(diagnostics(&db, provider), &[]);
    let imported = project(&db, &[(EVENTS, &caller)]);
    let base = facts(&db, provider);
    imported
        .set_dependencies(&mut db)
        .to(vec![("story".into(), base.into())]);
    assert_eq!(diagnostics(&db, imported), &[]);
    assert_eq!(
        value_sets(&db, imported)["country_flag"],
        ["signal".into()].into()
    );
    let local = project(&db, &[("src/mod.pdx", module), (EVENTS, &caller)]);
    assert_eq!(diagnostics(&db, local), &[]);
}

#[test]
fn module_callers_do_not_resolve_plain_script_defaults_as_private_event_names() {
    let db = Database::default();
    let source = r#"
        signal: country_event = { id = probe.1 hide_window = yes is_triggered_only = yes }
        country_event = { id = probe.2 hide_window = yes is_triggered_only = yes
            immediate = { fire = yes }
        }
    "#;
    let p = project(
        &db,
        &[
            ("src/mod.pdx", source),
            (
                EFFECTS,
                "fire = { country_event = { id = $WHICH|signal$ } }",
            ),
        ],
    );
    let errors = diagnostics(&db, p);
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(errors[0].code, Code::UnknownReference);
}

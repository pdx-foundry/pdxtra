use pdx_analysis::{
    Argument, Code, Database, Diagnostic, File, Project, Setter, Severity, diagnostics, facts,
};

mod window;

const EVENTS: &str = "events/probe.txt";
const ACTIONS: &str = "common/on_actions/probe.txt";
const EFFECTS: &str = "common/scripted_effects/probe.txt";
const TRIGGERS: &str = "common/scripted_triggers/probe.txt";
const ROOT: &str = "on_game_start_country = { events = { probe.1 } }";

fn project(db: &Database, files: &[(&str, &str)]) -> Project {
    let files = files
        .iter()
        .map(|&(path, text)| File::new(db, path.into(), text.into()))
        .collect();
    Project::builder("src/mod.pdx".into(), files, pdx_rules::bundled())
        .complete(true)
        .new(db)
}

fn event(id: &str, body: &str) -> String {
    format!("country_event = {{ id = {id} hide_window = yes is_triggered_only = yes {body} }}\n")
}

fn mismatch(errors: &[Diagnostic], text: &str, command: &str, found: &str) {
    let [error] = errors else {
        panic!("{errors:?}")
    };
    assert_eq!(error.code, Code::ScopeMismatch, "{error:?}");
    assert_eq!(&text[error.location.range.clone()], command);
    assert!(
        error.arguments.contains(&Argument::ScopeType(found.into())),
        "{error:?}"
    );
}

fn chains(second: &str) -> String {
    event(
        "probe.1",
        "immediate = {
        capital_scope = { save_event_target_as = target }
        country_event = { id = probe.2 }
    }",
    ) + &event("probe.2", second)
        + &event(
            "other.1",
            "immediate = {
        save_event_target_as = target
        if = { limit = { event_target:target = { is_ai = no } } set_country_flag = seen }
    }",
        )
}

#[test]
fn unrelated_chains_can_reuse_a_local_name() {
    let mut db = Database::default();
    let text = chains("trigger = { event_target:target = { is_capital = yes } }");
    let p = project(&db, &[(EVENTS, &text)]);
    assert!(diagnostics(&db, p).is_empty(), "{:?}", diagnostics(&db, p));
    let file = p.files(&db)[0];
    let wrong = text.replace("is_capital = yes", "is_ai = no");
    file.set_text(&mut db).to(wrong.clone().into());
    mismatch(diagnostics(&db, p), &wrong, "is_ai", "colony");
    let other = text.replace("is_ai = no", "is_capital = yes");
    file.set_text(&mut db).to(other.clone().into());
    mismatch(diagnostics(&db, p), &other, "is_capital", "country");
}

#[test]
fn the_later_save_warns_and_replaces_the_previous_type() {
    let db = Database::default();
    let text = chains(
        "immediate = {
        save_event_target_as = target
        event_target:target = { set_country_flag = good }
    }",
    );
    let p = project(&db, &[(EVENTS, &text)]);
    let errors = diagnostics(&db, p);
    let [warning] = errors.as_slice() else {
        panic!("{errors:?}")
    };
    assert_eq!(warning.code.as_str(), "event-target-overwrite");
    assert_eq!(warning.severity, Severity::Warning);
    let positions: Vec<_> = text
        .match_indices("= target")
        .map(|(i, _)| i + 2..i + 8)
        .collect();
    assert_eq!(warning.location.range, positions[1]);
    assert_eq!(warning.related.len(), 1);
    assert_eq!(warning.related[0].range, positions[0]);
}

#[test]
fn an_uncalled_event_is_open_but_a_known_hook_can_prove_absence() {
    let mut db = Database::default();
    let source = event(
        "probe.1",
        "trigger = { exists = event_target:unseen exists = event_target:never }",
    ) + &event("other.1", "immediate = { save_event_target_as = unseen }");
    let p = project(&db, &[(EVENTS, &source), (ACTIONS, "")]);
    assert!(diagnostics(&db, p).is_empty(), "{:?}", diagnostics(&db, p));
    let hook = p.files(&db)[1];
    hook.set_text(&mut db).to(ROOT.into());
    let errors = diagnostics(&db, p);
    assert_eq!(errors.len(), 2, "{errors:?}");
    for (error, name) in errors.iter().zip(["unseen", "never"]) {
        assert_eq!(error.code, Code::UnknownReference);
        assert_eq!(&source[error.location.range.clone()], name);
        assert!(
            !error
                .arguments
                .contains(&Argument::SuggestedId(name.into()))
        );
        assert!(
            !error
                .arguments
                .contains(&Argument::ActualKind("event_target".into()))
        );
    }
    hook.set_text(&mut db).to("".into());
    assert!(diagnostics(&db, p).is_empty());
}

#[test]
fn shared_effects_return_only_to_their_caller() {
    let db = Database::default();
    let effects = "remember = { save_event_target_as = target } relay = { remember = yes }";
    let source = event(
        "probe.1",
        "immediate = {
        capital_scope = { relay = yes }
        event_target:target = { set_country_flag = wrong }
    }",
    ) + &event(
        "other.1",
        "immediate = {
        relay = yes
        event_target:target = { set_country_flag = good }
    }",
    );
    let p = project(&db, &[(EVENTS, &source), (EFFECTS, effects)]);
    let errors = diagnostics(&db, p);
    mismatch(errors, &source, "set_country_flag", "colony");
    assert_eq!(
        errors[0].location.range.start,
        source.find("set_country_flag").unwrap()
    );
}

#[test]
fn each_reaching_type_must_work_in_commands_links_and_values() {
    let db = Database::default();
    let source = event(
        "probe.1",
        "immediate = {
        if = { limit = { is_ai = yes } capital_scope = { save_event_target_as = world } }
        else = { save_event_target_as = world }
        event_target:world = { set_country_flag = wrong }
        event_target:world.capital_scope = { set_planet_flag = good }
        capital_scope = { set_owner = event_target:world }
    }",
    );
    let p = project(&db, &[(EVENTS, &source)]);
    let errors = diagnostics(&db, p);
    assert_eq!(errors.len(), 3, "{errors:?}");
    for (error, command) in errors.iter().zip([
        "set_country_flag",
        "event_target:world.capital_scope",
        "event_target:world",
    ]) {
        mismatch(std::slice::from_ref(error), &source, command, "colony");
    }
}

#[test]
fn on_action_and_delayed_fires_use_the_targets_at_the_call() {
    let db = Database::default();
    let effects = "forward_it = { fire_on_action = { on_action = my_action } }";
    let actions = "my_action = { events = { probe.2 } random_events = { 10 = probe.3 5 = 0 } }";
    let source = event(
        "probe.1",
        "immediate = {
        capital_scope = { save_event_target_as = site }
        forward_it = yes
        country_event = { id = probe.4 days = 60 }
        save_event_target_as = site
    }",
    ) + &(2..=4)
        .map(|i| {
            event(
                &format!("probe.{i}"),
                "trigger = { event_target:site = { is_ai = no } }",
            )
        })
        .collect::<String>();
    let p = project(
        &db,
        &[(EVENTS, &source), (EFFECTS, effects), (ACTIONS, actions)],
    );
    let errors = diagnostics(&db, p);
    assert_eq!(errors.len(), 4, "{errors:?}");
    assert_eq!(
        errors
            .iter()
            .filter(|e| e.code.as_str() == "event-target-overwrite")
            .count(),
        1
    );
    for error in errors.iter().filter(|e| e.code == Code::ScopeMismatch) {
        mismatch(std::slice::from_ref(error), &source, "is_ai", "colony");
    }
}

#[test]
fn a_vanilla_event_and_an_imported_effect_can_reach_a_mod_event() {
    let mut db = Database::default();
    let sender = event(
        "probe.1",
        "immediate = { mark = yes country_event = { id = probe.2 } }",
    );
    let base = project(
        &db,
        &[
            (EVENTS, &sender),
            (
                EFFECTS,
                "mark = { capital_scope = { save_event_target_as = site } }",
            ),
            (ACTIONS, ROOT),
        ],
    );
    let source = event(
        "probe.2",
        "trigger = { event_target:site = { is_ai = no } }",
    ) + &event("other.1", "immediate = { save_event_target_as = site }");
    let p = project(&db, &[(EVENTS, &source)]);
    let vanilla = facts(&db, base);
    p.set_vanilla(&mut db).to(Some(vanilla.into()));
    mismatch(diagnostics(&db, p), &source, "is_ai", "colony");
}

fn counts(db: &Database, p: Project) -> (usize, usize, usize) {
    let c = pdx_analysis::event_target_coverage(db, p);
    (c.known, c.uncertain, c.missing)
}

#[test]
fn order_and_uncertainty_use_the_same_read_outcomes_as_the_report() {
    let db = Database::default();
    let source = event(
        "probe.1",
        "immediate = {
        if = { limit = { exists = event_target:early } }
        save_event_target_as = early
        event_target:early = { set_country_flag = right }
        from = { save_event_target_as = unknown }
        event_target:unknown = { set_country_flag = deferred }
    }",
    ) + &event("open.1", "trigger = { exists = event_target:early }");
    let p = project(&db, &[(EVENTS, &source), (ACTIONS, ROOT)]);
    assert_eq!(counts(&db, p), (1, 2, 1));
    let [error] = diagnostics(&db, p).as_slice() else {
        panic!("{:?}", diagnostics(&db, p))
    };
    assert_eq!(error.code, Code::UnknownReference);
    assert_eq!(error.location.range.start, source.find("early").unwrap());
    let mut_sites = pdx_analysis::mutation_sites(&db, p)
        .into_iter()
        .filter(|r| r.family == pdx_analysis::ReferenceFamily::EventTarget)
        .map(|r| r.origin.source.range.start)
        .collect::<Vec<_>>();
    assert_eq!(mut_sites, [source.find("early = {").unwrap()]);
}

#[test]
fn shared_trigger_joins_the_two_callers_and_reports_the_failing_type_once() {
    let db = Database::default();
    let triggers = "test_target = { event_target:subject = { is_ai = yes } }";
    let reads = "if = { limit = { test_target = yes } }";
    let source = event(
        "probe.1",
        &format!("immediate = {{ capital_scope = {{ save_event_target_as = subject }} {reads} }}"),
    ) + &event(
        "other.1",
        &format!("immediate = {{ save_event_target_as = subject {reads} }}"),
    );
    let p = project(&db, &[(EVENTS, &source), (TRIGGERS, triggers)]);
    mismatch(diagnostics(&db, p), triggers, "is_ai", "colony");
    assert_eq!(counts(&db, p), (1, 0, 0));
    let open = event("unknown.1", "trigger = { test_target = yes }");
    let p = project(&db, &[(EVENTS, &(source + &open)), (TRIGGERS, triggers)]);
    assert_eq!(counts(&db, p), (0, 1, 0));
    assert!(diagnostics(&db, p).is_empty());
}

#[test]
fn a_copy_uses_the_type_when_its_selector_opened() {
    let db = Database::default();
    let source = event(
        "probe.1",
        "immediate = {
        capital_scope = { save_event_target_as = a }
        event_target:a = {
            root = { save_event_target_as = a }
            save_event_target_as = b
        }
        event_target:a = { set_country_flag = good }
        event_target:b = { set_country_flag = wrong }
    }",
    );
    let p = project(&db, &[(EVENTS, &source)]);
    let errors = diagnostics(&db, p);
    assert_eq!(errors.len(), 2, "{errors:?}");
    mismatch(&errors[..1], &source, "set_country_flag", "colony");
    assert_eq!(errors[1].code, Code::EventTargetOverwrite);
    assert_eq!(counts(&db, p), (3, 0, 0));
}

#[test]
fn top_level_trigger_precedes_immediate_but_display_and_option_tests_follow_it() {
    let db = Database::default();
    let text = r#"country_event = { id = probe.1 is_triggered_only = yes
        title = name picture = GFX_event_test
        desc = { trigger = { event_target:home = { is_ai = yes } } text = desc }
        after = { event_target:choice = { set_country_flag = bad } }
        option = {
            name = a
            trigger = { event_target:home = { is_ai = no } }
            capital_scope = { save_event_target_as = choice }
        }
        option = {
            name = b
            allow = { event_target:home = { is_capital = yes } }
            save_event_target_as = choice
        }
        immediate = { capital_scope = { save_event_target_as = home } }
        trigger = { exists = event_target:home }
    }"#;
    let p = project(&db, &[(EVENTS, text), (ACTIONS, ROOT)]);
    let errors = diagnostics(&db, p);
    let scopes: Vec<_> = errors
        .iter()
        .filter(|e| e.code == Code::ScopeMismatch)
        .map(|e| &text[e.location.range.clone()])
        .collect();
    assert_eq!(scopes, ["is_ai", "set_country_flag", "is_ai"], "{errors:?}");
    assert!(!errors.iter().any(|e| e.code == Code::EventTargetOverwrite));
    assert_eq!(counts(&db, p), (4, 0, 1));
    assert!(errors.iter().any(|e| e.code == Code::UnknownReference
        && e.location.range.start == text.rfind("home").unwrap()));
}

#[test]
fn an_engine_list_uses_independent_snapshots_and_fires_do_not_write_back() {
    let db = Database::default();
    let source = event(
        "probe.1",
        "immediate = {
        country_event = { id = child.1 }
        event_target:later = { set_country_flag = no }
        save_event_target_as = earlier
    }",
    ) + &event(
        "child.1",
        "trigger = { exists = event_target:earlier } immediate = { save_event_target_as = later }",
    ) + &event("probe.2", "trigger = { exists = event_target:earlier }");
    let p = project(
        &db,
        &[
            (EVENTS, &source),
            (
                ACTIONS,
                "on_game_start_country = { events = { probe.1 probe.2 } }",
            ),
        ],
    );
    assert_eq!(counts(&db, p), (0, 0, 3));
    assert_eq!(diagnostics(&db, p).len(), 3, "{:?}", diagnostics(&db, p));
}

#[test]
fn a_direct_event_field_keeps_an_otherwise_closed_event_open() {
    let db = Database::default();
    let text = event("probe.1", "immediate = { fleet_event = { id = probe.2 } }")
        + "fleet_event = { id = probe.2 hide_window = yes is_triggered_only = yes trigger = { exists = event_target:unseen } }";
    let callback = (
        "common/archaeological_site_types/probe.txt",
        "excavation = { stages = 1 stage = { event = probe.2 } }",
    );
    let p = project(&db, &[(EVENTS, &text), (ACTIONS, ROOT)]);
    assert_eq!(counts(&db, p), (0, 0, 1));
    let both = project(&db, &[(EVENTS, &text), (ACTIONS, ROOT), callback]);
    assert_eq!(counts(&db, both), (0, 1, 0));
    let base = facts(&db, project(&db, &[callback]));
    let imported = Project::builder(EVENTS.into(), p.files(&db).clone(), pdx_rules::bundled())
        .vanilla(Some(base.into()))
        .new(&db);
    assert_eq!(counts(&db, imported), (0, 1, 0));
}

#[test]
fn special_project_callbacks_contribute_alongside_other_fires_even_through_a_library() {
    let db = Database::default();
    let first = event(
        "probe.1",
        "immediate = { country_event = { id = probe.2 } }",
    ) + &event(
        "probe.2",
        "immediate = { fire_on_action = { on_action = custom } }",
    );
    let last = event(
        "probe.3",
        "trigger = { event_target:project_owner = { is_capital = yes } }",
    );
    let actions = "custom = { events = { probe.3 } }";
    for (save, expected) in [
        ("save_event_target_as = project_owner", (1, 0, 0)),
        ("", (0, 1, 0)),
    ] {
        let callback = format!(
            "special_project = {{ key = p event_scope = ship_event on_success = {{ owner = {{ {save} country_event = {{ id = probe.2 }} }} }} }}"
        );
        let inputs = [
            (EVENTS, first.as_str()),
            (ACTIONS, ROOT),
            ("common/special_projects/p.txt", &callback),
        ];
        let base = facts(&db, project(&db, &inputs));
        let combined = project(
            &db,
            &[
                inputs[0],
                inputs[1],
                inputs[2],
                ("events/mod.txt", &last),
                ("common/on_actions/mod.txt", actions),
            ],
        );
        let extra = project(&db, &[(EVENTS, &last), (ACTIONS, actions)]);
        let imported = Project::builder(
            EVENTS.into(),
            extra.files(&db).clone(),
            pdx_rules::bundled(),
        )
        .vanilla(Some(base.into()))
        .new(&db);
        assert_eq!(
            counts(&db, combined),
            expected,
            "{:?}",
            diagnostics(&db, combined)
        );
        assert_eq!(
            counts(&db, imported),
            expected,
            "{:?}",
            diagnostics(&db, imported)
        );
        if !save.is_empty() {
            mismatch(diagnostics(&db, imported), &last, "is_capital", "country");
        }
    }
}

#[test]
fn a_cycle_has_a_finite_solution_and_removing_the_entry_changes_it() {
    let mut db = Database::default();
    let source = event(
        "probe.1",
        "immediate = { capital_scope = { save_event_target_as = home } country_event = { id = probe.2 } }",
    ) + &event(
        "probe.2",
        "trigger = { event_target:home = { is_ai = yes } } immediate = { country_event = { id = probe.3 } }",
    ) + &event(
        "probe.3",
        "immediate = { country_event = { id = probe.2 } }",
    );
    let p = project(&db, &[(EVENTS, &source)]);
    let file = p.files(&db)[0];
    mismatch(diagnostics(&db, p), &source, "is_ai", "colony");
    for text in [
        source.replace("country_event = { id = probe.2 }", ""),
        source.clone(),
    ] {
        file.set_text(&mut db).to(text.clone().into());
        let fresh = Database::default();
        let expected = project(&fresh, &[(EVENTS, &text)]);
        assert_eq!(counts(&db, p), counts(&fresh, expected));
        assert_eq!(diagnostics(&db, p), diagnostics(&fresh, expected));
        assert_eq!(facts(&db, p), facts(&fresh, expected));
    }
}

#[test]
fn alternatives_do_not_overwrite_each_other_and_a_loop_can_supply_its_next_read() {
    let db = Database::default();
    let source = event(
        "probe.1",
        "immediate = {
        random_list = {
            1 = { capital_scope = { save_event_target_as = item } }
            1 = { save_event_target_as = item }
        }
        event_target:item = { set_country_flag = wrong }
        while = {
            count = 2
            event_target:previous_item = { set_country_flag = wrong }
            capital_scope = { save_event_target_as = previous_item }
        }
    }",
    );
    let p = project(&db, &[(EVENTS, &source), (ACTIONS, ROOT)]);
    let errors = diagnostics(&db, p);
    assert_eq!(counts(&db, p), (2, 0, 0));
    assert_eq!(errors.len(), 2, "{errors:?}");
    for error in errors {
        mismatch(
            std::slice::from_ref(error),
            &source,
            "set_country_flag",
            "colony",
        );
    }
}

#[test]
fn globals_merge_across_chains_but_overwrites_require_order() {
    let db = Database::default();
    let source = event(
        "probe.1",
        "immediate = { save_global_event_target_as = shared }",
    ) + &event(
        "other.1",
        "immediate = { capital_scope = { save_global_event_target_as = shared } }",
    ) + &event(
        "read.1",
        "trigger = { event_target:shared = { is_ai = no } }",
    );
    let p = project(&db, &[(EVENTS, &source)]);
    mismatch(diagnostics(&db, p), &source, "is_ai", "colony");
    assert_eq!(counts(&db, p), (1, 0, 0));
}

#[test]
fn an_inline_expansion_retains_its_own_reaching_saves() {
    let mut db = Database::default();
    let source = event(
        "probe.1",
        "immediate = { save_event_target_as = site inline_script = check_site }",
    ) + &event(
        "other.1",
        "immediate = { capital_scope = { save_event_target_as = site } inline_script = check_site }",
    );
    let p = project(
        &db,
        &[
            (EVENTS, &source),
            (
                "common/inline_scripts/check_site.txt",
                "event_target:site = { set_country_flag = checked }",
            ),
        ],
    );
    assert_eq!(counts(&db, p), (2, 0, 0));
    let [error] = diagnostics(&db, p).as_slice() else {
        panic!("{:?}", diagnostics(&db, p))
    };
    assert_eq!(error.code, Code::ScopeMismatch);
    assert_eq!(
        error.location.range.start,
        source.rfind("inline_script").unwrap()
    );
    assert_eq!(
        error.related[0].path.to_str(),
        Some("common/inline_scripts/check_site.txt")
    );

    // The same inline source has two different incoming bindings. Move
    // both calls and the shared body without changing those bindings.
    let [caller, script] = p.files(&db)[..] else {
        unreachable!()
    };
    let shifted = format!("# shifted\n{source}");
    let body = "# comment\nevent_target:site = { set_country_flag = checked }";
    caller.set_text(&mut db).to(shifted.clone().into());
    script.set_text(&mut db).to(body.into());
    let fresh = Database::default();
    let rebuilt = project(
        &fresh,
        &[
            (EVENTS, &shifted),
            ("common/inline_scripts/check_site.txt", body),
        ],
    );
    let errors = diagnostics(&db, p);
    assert_eq!(errors, diagnostics(&fresh, rebuilt));
    assert_eq!(
        errors[0].location.range.start,
        shifted.rfind("inline_script").unwrap()
    );
    assert_eq!(
        errors[0].related[0].range.start,
        body.find("set_country_flag").unwrap()
    );
}

#[test]
fn a_constructed_selector_uses_the_saved_scope_inside_the_script() {
    let db = Database::default();
    let effects = "inspect = { event_target:site_$ID$ = { set_country_flag = wrong } }";
    let text = event(
        "probe.1",
        "immediate = {
        capital_scope = { save_event_target_as = site_a }
        inspect = { ID = a }
    }",
    );
    let p = project(&db, &[(ACTIONS, ROOT), (EVENTS, &text), (EFFECTS, effects)]);
    mismatch(diagnostics(&db, p), effects, "set_country_flag", "colony");
    assert_eq!(counts(&db, p), (1, 0, 0));
}

#[test]
fn a_concrete_parameter_can_supply_an_event_id() {
    let db = Database::default();
    let effects = "fire = { country_event = { id = probe.$ID$ days = 12 } }";
    let text = event(
        "probe.1",
        "immediate = {
        capital_scope = { save_event_target_as = site }
        fire = { ID = 2 }
    }",
    ) + &event(
        "probe.2",
        "trigger = { event_target:site = { is_ai = yes } }",
    );
    let p = project(&db, &[(ACTIONS, ROOT), (EVENTS, &text), (EFFECTS, effects)]);
    mismatch(diagnostics(&db, p), &text, "is_ai", "colony");
}

#[test]
fn a_missing_name_in_an_uncalled_event_is_not_a_typo_even_with_no_other_saves() {
    let db = Database::default();
    let text = event(
        "probe.1",
        "trigger = { event_target:never = { is_ai = no } }",
    );
    let p = project(&db, &[(EVENTS, &text)]);
    assert!(diagnostics(&db, p).is_empty());
    assert_eq!(counts(&db, p), (0, 1, 0));
}

#[test]
fn known_parameter_guards_select_the_save_and_return_its_type() {
    let db = Database::default();
    let effects = "choose = {
        [[COUNTRY] save_event_target_as = home ]
        [[!COUNTRY] capital_scope = { save_event_target_as = home } ]
    }";
    let text = event(
        "probe.1",
        "immediate = {
        choose = { COUNTRY = yes }
        event_target:home = { set_country_flag = good }
    }",
    ) + &event(
        "other.1",
        "immediate = {
        choose = { COUNTRY = no }
        event_target:home = { set_country_flag = bad }
    }",
    );
    let p = project(&db, &[(EVENTS, &text), (EFFECTS, effects)]);
    mismatch(diagnostics(&db, p), &text, "set_country_flag", "colony");
    assert_eq!(counts(&db, p), (2, 0, 0));
}

#[test]
fn a_scripted_global_save_gets_the_type_of_the_call() {
    let db = Database::default();
    let effects = "publish = { save_global_event_target_as = home }";
    let text = event(
        "probe.1",
        "immediate = { capital_scope = { publish = yes } }",
    ) + &event(
        "other.1",
        "trigger = { event_target:home = { is_ai = no } }",
    );
    let p = project(&db, &[(EVENTS, &text), (EFFECTS, effects)]);
    mismatch(diagnostics(&db, p), &text, "is_ai", "colony");
}

#[test]
fn a_guard_against_an_existing_binding_prevents_an_overwrite() {
    let db = Database::default();
    let text = event(
        "probe.1",
        "immediate = {
        random_owned_planet = { save_event_target_as = candidate }
        if = { limit = { NOT = { exists = event_target:candidate } }
            save_event_target_as = candidate
        }
    }",
    );
    let p = project(&db, &[(EVENTS, &text), (ACTIONS, ROOT)]);
    assert!(diagnostics(&db, p).is_empty(), "{:?}", diagnostics(&db, p));
}

#[test]
fn a_quoted_action_in_a_wrapper_observes_and_updates_only_its_chain() {
    let mut db = Database::default();
    let effects = "run = { $COMMAND$ } wrapper = { run = { COMMAND = $ACTION$ } }";
    let text = event(
        "probe.1",
        r#"immediate = {
        capital_scope = { save_event_target_as = selected }
        wrapper = { ACTION = "event_target:selected = { save_event_target_as = copied }" }
        event_target:copied = { set_country_flag = wrong }
    }"#,
    ) + &event("other.1", "immediate = { save_event_target_as = copied }");
    let p = project(&db, &[(EVENTS, &text), (EFFECTS, effects)]);
    mismatch(diagnostics(&db, p), &text, "set_country_flag", "colony");
    assert_eq!(counts(&db, p), (2, 0, 0));

    let file = p.files(&db)[0];
    let shifted = text.replace("wrapper =", "# move the quoted selector\nwrapper =");
    file.set_text(&mut db).to(shifted.clone().into());
    mismatch(diagnostics(&db, p), &shifted, "set_country_flag", "colony");
    file.set_text(&mut db)
        .to(shifted.replace("capital_scope", "root").into());
    assert!(diagnostics(&db, p).is_empty(), "{:?}", diagnostics(&db, p));
}

#[test]
fn unselected_branches_are_independent_but_an_exhaustive_join_keeps_all_witnesses() {
    let db = Database::default();
    let text = event(
        "probe.1",
        "immediate = {
        if = { limit = { is_ai = yes } capital_scope = { save_event_target_as = prior } }
        else = { capital_scope = { save_event_target_as = prior } }
        save_event_target_as = prior
    }",
    );
    let p = project(&db, &[(EVENTS, &text)]);
    let [warning] = diagnostics(&db, p).as_slice() else {
        panic!("{:?}", diagnostics(&db, p))
    };
    assert_eq!(warning.code, Code::EventTargetOverwrite);
    assert_eq!(warning.related.len(), 2);
}

#[test]
fn library_transfers_never_export_body_text_defaults_or_locations() {
    let db = Database::default();
    let effects = r#"
        noted = {
            $PICK|private_selector$ = { save_event_target_as = site_$ID|private_default$ }
            log = "private body"
        }
        another = { noted = { PICK = root ID = one UNUSED = private_operand } }
        dispatch = { $CMD|private_command$ = $ID|private_operand$ }
    "#;
    let p = project(&db, &[(EFFECTS, effects)]);
    let transfers = format!("{:?}", facts(&db, p).target_flow);
    assert!(!transfers.contains("private"), "{transfers}");
    assert!(!transfers.contains(EFFECTS), "{transfers}");
}

#[test]
fn script_insertion_and_script_saves_share_execution_order() {
    let db = Database::default();
    let effects = "choose = { capital_scope = { save_event_target_as = arg_$KEY$ } event_target:arg_$KEY$ = { $ACTION$ } }";
    let text = event(
        "probe.1",
        r#"immediate = {
        choose = { KEY = one ACTION = "set_country_flag = bad" }
    }"#,
    );
    let p = project(&db, &[(ACTIONS, ROOT), (EVENTS, &text), (EFFECTS, effects)]);
    mismatch(diagnostics(&db, p), &text, "set_country_flag", "colony");
}

#[test]
fn a_cycle_without_an_entry_is_open_at_each_event() {
    for (writer, reader) in [("probe.1", "probe.2"), ("probe.2", "probe.1")] {
        let db = Database::default();
        let text = event(
            writer,
            &format!(
                "immediate = {{
            capital_scope = {{ save_event_target_as = home }}
            country_event = {{ id = {reader} }}
        }}"
            ),
        ) + &event(
            reader,
            &format!(
                "trigger = {{ event_target:home = {{ is_ai = yes }} }}
            immediate = {{ country_event = {{ id = {writer} }} }}"
            ),
        );
        let p = project(&db, &[(EVENTS, &text)]);
        assert_eq!(counts(&db, p), (0, 1, 0), "{writer}");
        assert!(diagnostics(&db, p).is_empty(), "{:?}", diagnostics(&db, p));
    }
}

#[test]
fn a_repeated_call_observes_the_save_inside_each_invocation() {
    let db = Database::default();
    let effects = "inspect = {
        save_event_target_as = site_$ID$
        event_target:site_$ID$ = { set_country_flag = seen }
    }";
    let text = event(
        "probe.1",
        "immediate = {
        if = { limit = { is_ai = yes } inspect = { ID = one } }
        else = { inspect = { ID = one } }
    }",
    );
    let p = project(&db, &[(ACTIONS, ROOT), (EVENTS, &text), (EFFECTS, effects)]);
    assert!(diagnostics(&db, p).is_empty(), "{:?}", diagnostics(&db, p));
    assert_eq!(counts(&db, p), (2, 0, 0));
}

#[test]
fn a_computed_command_can_save_a_target_in_the_callers_scope() {
    let db = Database::default();
    let effects = "dispatch = { $COMMAND$ = site }";
    let text = event(
        "probe.1",
        "immediate = {
        capital_scope = { dispatch = { COMMAND = save_event_target_as } }
        event_target:site = { set_country_flag = wrong }
    }",
    );
    let p = project(&db, &[(ACTIONS, ROOT), (EVENTS, &text), (EFFECTS, effects)]);
    mismatch(diagnostics(&db, p), &text, "set_country_flag", "colony");
    assert_eq!(counts(&db, p), (1, 0, 0));
}

#[test]
fn global_types_learned_from_callers_also_reach_copies() {
    let db = Database::default();
    let effects = "publish = { save_global_event_target_as = home }";
    let text = event(
        "probe.1",
        "immediate = { capital_scope = { publish = yes } }",
    ) + &event(
        "other.1",
        "immediate = {
            event_target:home = { save_global_event_target_as = second }
            event_target:second = { save_event_target_as = copied }
            event_target:copied = { set_country_flag = wrong }
        }",
    );
    let p = project(&db, &[(EVENTS, &text), (EFFECTS, effects)]);
    mismatch(diagnostics(&db, p), &text, "set_country_flag", "colony");
    assert_eq!(counts(&db, p), (3, 0, 0));
}

#[test]
fn the_consumer_can_supply_a_script_that_needs_a_library_argument() {
    let mut db = Database::default();
    let sender = event("probe.1", "immediate = { supplied = { NAME = home } }");
    let reader = event(
        "probe.2",
        "trigger = { event_target:home = { is_ai = yes } }",
    );
    let script = "supplied = {
        capital_scope = { save_event_target_as = $NAME$ }
        country_event = { id = probe.2 }
    }";
    let base = project(&db, &[(ACTIONS, ROOT), (EVENTS, &sender)]);
    let combined = project(
        &db,
        &[
            (ACTIONS, ROOT),
            ("events/sender.txt", &sender),
            (EVENTS, &reader),
            (EFFECTS, script),
        ],
    );
    let consumer = project(&db, &[(EVENTS, &reader), (EFFECTS, script)]);
    let vanilla = facts(&db, base);
    consumer.set_vanilla(&mut db).to(Some(vanilla.into()));
    mismatch(diagnostics(&db, combined), &reader, "is_ai", "colony");
    assert_eq!(diagnostics(&db, consumer), diagnostics(&db, combined));
    assert_eq!(counts(&db, consumer), (1, 0, 0));
}

#[test]
fn a_fallback_in_a_target_name_does_not_split_the_selector() {
    let db = Database::default();
    let effects = "inspect = { event_target:site_$ID|two$ = { set_country_flag = wrong } }";
    let text = event(
        "probe.1",
        "immediate = {
        capital_scope = { save_event_target_as = site_one }
        inspect = { ID = one }
    }",
    );
    let p = project(&db, &[(ACTIONS, ROOT), (EVENTS, &text), (EFFECTS, effects)]);
    mismatch(diagnostics(&db, p), effects, "set_country_flag", "colony");
    assert_eq!(counts(&db, p), (1, 0, 0));
}

#[test]
fn a_single_iteration_has_no_back_edge() {
    let db = Database::default();
    let text = event(
        "probe.1",
        "immediate = {
        while = { count = 1
            save_event_target_as = site
            capital_scope = { save_event_target_as = site }
        }
        event_target:site = { set_planet_flag = ok }
    }",
    );
    let p = project(&db, &[(EVENTS, &text)]);
    let [warning] = diagnostics(&db, p).as_slice() else {
        panic!("{:?}", diagnostics(&db, p))
    };
    assert_eq!(warning.code, Code::EventTargetOverwrite);
    assert_eq!(
        warning.related[0].range.start,
        text.find("= site").unwrap() + 2
    );
    assert_eq!(counts(&db, p), (1, 0, 0));
}

#[test]
fn a_save_from_an_imported_events_from_slot_reaches_the_consumer() {
    let mut db = Database::default();
    let sender = event(
        "probe.1",
        "immediate = {
        from = { save_event_target_as = home }
        country_event = { id = probe.2 }
    }",
    );
    let reader = event(
        "probe.2",
        "trigger = { event_target:home = { is_ai = yes } }",
    );
    let hook = "on_rebels_take_planet = { events = { probe.1 } }";
    let base = project(&db, &[(ACTIONS, hook), (EVENTS, &sender)]);
    let p = project(&db, &[(EVENTS, &reader)]);
    let vanilla = facts(&db, base);
    p.set_vanilla(&mut db).to(Some(vanilla.into()));
    mismatch(diagnostics(&db, p), &reader, "is_ai", "colony");
    assert_eq!(counts(&db, p), (1, 0, 0));
}

#[test]
fn an_imported_fire_supplies_from_for_a_save_in_a_local_event() {
    let mut db = Database::default();
    let sender = event(
        "probe.1",
        "immediate = { country_event = { id = probe.2 } }",
    );
    let reader = event(
        "probe.2",
        "immediate = {
        from = { save_event_target_as = home }
        event_target:home = { set_planet_flag = wrong }
    }",
    );
    let base = project(&db, &[(ACTIONS, ROOT), (EVENTS, &sender)]);
    let p = project(&db, &[(EVENTS, &reader)]);
    let vanilla = facts(&db, base);
    p.set_vanilla(&mut db).to(Some(vanilla.into()));
    mismatch(diagnostics(&db, p), &reader, "set_planet_flag", "country");
}

#[test]
fn a_guarded_fire_below_a_parameter_selector_passes_the_snapshot() {
    let db = Database::default();
    let effects = "go = {
        [[FIRE] $SELECTOR$ = { country_event = { id = probe.2 } } ]
    }";
    let text = event(
        "probe.1",
        "immediate = {
        capital_scope = { save_event_target_as = place }
        go = { FIRE = yes SELECTOR = root }
    }",
    ) + &event(
        "probe.2",
        "trigger = { event_target:place = { is_ai = yes } }",
    );
    let p = project(&db, &[(ACTIONS, ROOT), (EVENTS, &text), (EFFECTS, effects)]);
    mismatch(diagnostics(&db, p), &text, "is_ai", "colony");
}

#[test]
fn saving_the_same_object_twice_cannot_change_its_type() {
    let db = Database::default();
    let text = event(
        "probe.1",
        "immediate = {
        save_global_event_target_as = shared
        event_target:shared = { mark = yes }
    }",
    ) + &event(
        "probe.2",
        "immediate = {
        capital_scope = { save_global_event_target_as = shared }
    }",
    );
    let p = project(
        &db,
        &[
            (EVENTS, &text),
            (
                EFFECTS,
                "mark = { save_event_target_as = home save_event_target_as = home }",
            ),
        ],
    );
    assert!(diagnostics(&db, p).is_empty(), "{:?}", diagnostics(&db, p));
}

#[test]
fn independent_prior_types_are_one_warning_at_the_later_save() {
    let db = Database::default();
    let text = event(
        "probe.1",
        "immediate = {
        if = { limit = { is_ai = yes } capital_scope = { save_event_target_as = home } }
        else = { save_event_target_as = home }
        capital_scope = { solar_system = { save_event_target_as = home } }
    }",
    );
    let p = project(&db, &[(EVENTS, &text)]);
    let [warning] = diagnostics(&db, p).as_slice() else {
        panic!("{:?}", diagnostics(&db, p))
    };
    assert_eq!(warning.code, Code::EventTargetOverwrite);
    assert_eq!(warning.related.len(), 2);
    assert_eq!(
        warning.arguments[1],
        Argument::ExpectedForm("colony, country".into())
    );
    assert_eq!(warning.arguments[2], Argument::ScopeType("system".into()));
}

#[test]
fn two_calls_to_one_save_can_replace_different_types() {
    let db = Database::default();
    for (command, effects) in [
        ("mark", "mark = { save_event_target_as = home }"),
        (
            "relay",
            "mark = { save_event_target_as = home } relay = { mark = yes }",
        ),
        (
            "wrap",
            "mark = { save_event_target_as = home } relay = { mark = yes } wrap = { relay = yes }",
        ),
    ] {
        let text = event(
            "probe.1",
            &format!("immediate = {{ {command} = yes capital_scope = {{ {command} = yes }} }}"),
        );
        let p = project(&db, &[(EVENTS, &text), (EFFECTS, effects)]);
        let [warning] = diagnostics(&db, p).as_slice() else {
            panic!("{command}: {:?}", diagnostics(&db, p))
        };
        assert_eq!(warning.code, Code::EventTargetOverwrite);
        assert_eq!(warning.location.path.to_str(), Some(EVENTS));
        assert_eq!(warning.location.range.start, text.rfind(command).unwrap());
        assert_eq!(warning.related[0].path.to_str(), Some(EVENTS));
        assert_eq!(warning.related[0].range.start, text.find(command).unwrap());
    }
}

#[test]
fn a_positive_count_executes_at_least_once_and_clears_the_old_type() {
    let db = Database::default();
    let text = event(
        "probe.1",
        "immediate = {
        save_event_target_as = home
        while = { count = 2 capital_scope = { save_event_target_as = home } }
        event_target:home = { set_planet_flag = valid }
    }",
    );
    let p = project(&db, &[(EVENTS, &text)]);
    let [warning] = diagnostics(&db, p).as_slice() else {
        panic!("{:?}", diagnostics(&db, p))
    };
    assert_eq!(warning.code, Code::EventTargetOverwrite);
}

#[test]
fn a_scope_argument_uses_the_binding_at_substitution() {
    let db = Database::default();
    let text = event(
        "probe.1",
        "immediate = {
        capital_scope = { save_event_target_as = home }
        apply = { TARGET = event_target:home }
    }",
    );
    let effects = "apply = { save_event_target_as = home $TARGET$ = { set_country_flag = seen } }";
    let p = project(&db, &[(ACTIONS, ROOT), (EVENTS, &text), (EFFECTS, effects)]);
    let [warning] = diagnostics(&db, p).as_slice() else {
        panic!("{:?}", diagnostics(&db, p))
    };
    assert_eq!(warning.code, Code::EventTargetOverwrite);
    assert_eq!(counts(&db, p), (1, 0, 0));
}

#[test]
fn an_unrestricted_parameter_selector_is_still_a_target_read() {
    let db = Database::default();
    let text = event(
        "probe.1",
        "immediate = { apply = { TARGET = event_target:home } }",
    );
    let effects = "apply = { $TARGET$ = { save_event_target_as = copied } }";
    let p = project(&db, &[(ACTIONS, ROOT), (EVENTS, &text), (EFFECTS, effects)]);
    let [error] = diagnostics(&db, p).as_slice() else {
        panic!("{:?}", diagnostics(&db, p))
    };
    assert_eq!(error.code, Code::UnknownReference);
    assert_eq!(&text[error.location.range.clone()], "home");
    assert_eq!(counts(&db, p), (0, 0, 1));
}

#[test]
fn a_computed_effect_does_not_add_a_second_unknown_caller() {
    let db = Database::default();
    let text = event(
        "probe.1",
        "immediate = {
        capital_scope = { save_event_target_as = home }
        dispatch = { COMMAND = forward }
    }",
    ) + &event(
        "probe.2",
        "trigger = { event_target:home = { is_ai = yes } }",
    );
    let effects = "dispatch = { $COMMAND$ = yes } forward = { country_event = { id = probe.2 } }";
    let p = project(&db, &[(ACTIONS, ROOT), (EVENTS, &text), (EFFECTS, effects)]);
    mismatch(diagnostics(&db, p), &text, "is_ai", "colony");
}

#[test]
fn a_library_caller_can_bind_a_parameter_used_differently_in_an_override() {
    let mut db = Database::default();
    let sender = event("probe.1", "immediate = { supplied = { NAME = home } }");
    let base = project(
        &db,
        &[
            (ACTIONS, ROOT),
            (EVENTS, &sender),
            (EFFECTS, "supplied = { log = $NAME$ }"),
        ],
    );
    let reader = event(
        "probe.2",
        "trigger = { event_target:home = { is_ai = yes } }",
    );
    let script = "supplied = {
        capital_scope = { save_event_target_as = $NAME$ }
        country_event = { id = probe.2 }
    }";
    let p = project(&db, &[(EVENTS, &reader), (EFFECTS, script)]);
    let vanilla = facts(&db, base);
    p.set_vanilla(&mut db).to(Some(vanilla.into()));
    mismatch(diagnostics(&db, p), &reader, "is_ai", "colony");
}

#[test]
fn a_shadowed_library_body_contributes_no_global_saves() {
    let mut db = Database::default();
    let sender = event(
        "probe.1",
        "immediate = { publish = yes country_event = { id = probe.2 } }",
    );
    let base = project(
        &db,
        &[
            (ACTIONS, ROOT),
            (EVENTS, &sender),
            (EFFECTS, "publish = { save_global_event_target_as = home }"),
        ],
    );
    let reader = event(
        "probe.2",
        "trigger = { event_target:home = { is_capital = yes } }",
    );
    let script = "publish = { capital_scope = { save_global_event_target_as = home } }";
    let p = project(&db, &[(EVENTS, &reader), (EFFECTS, script)]);
    let vanilla = facts(&db, base);
    p.set_vanilla(&mut db).to(Some(vanilla.into()));
    assert!(diagnostics(&db, p).is_empty(), "{:?}", diagnostics(&db, p));
    assert_eq!(counts(&db, p), (1, 0, 0));
}

#[test]
fn a_definite_reset_restarts_both_global_typing_and_overwrite_history() {
    for clear in [
        "clear_global_event_target = home",
        "clear_global_event_targets = yes",
    ] {
        let db = Database::default();
        let text = event(
            "probe.1",
            &format!(
                "immediate = {{
            save_global_event_target_as = home
            {clear}
            capital_scope = {{ save_global_event_target_as = home }}
            event_target:home = {{ set_planet_flag = valid set_country_flag = wrong }}
        }}"
            ),
        );
        let p = project(&db, &[(EVENTS, &text)]);
        mismatch(diagnostics(&db, p), &text, "set_country_flag", "colony");
        assert_eq!(counts(&db, p), (1, 0, 0));
    }
}

#[test]
fn a_constructed_event_id_preserves_explicit_from_overrides() {
    let db = Database::default();
    let text = event("probe.1", "immediate = { fire = { ID = 2 } }")
        + &event(
            "probe.2",
            "immediate = {
            from = { save_event_target_as = place }
            event_target:place = { set_country_flag = wrong }
        }",
        );
    let effects =
        "fire = { country_event = { id = probe.$ID$ scopes = { from = capital_scope } } }";
    let p = project(&db, &[(ACTIONS, ROOT), (EVENTS, &text), (EFFECTS, effects)]);
    mismatch(diagnostics(&db, p), &text, "set_country_flag", "colony");
}

#[test]
fn an_incomplete_project_cannot_test_absence_by_mutation() {
    let mut db = Database::default();
    let text = event(
        "probe.1",
        "immediate = { save_event_target_as = known event_target:known = { set_country_flag = valid } }",
    );
    let p = project(&db, &[(EVENTS, &text), (ACTIONS, ROOT)]);
    p.set_complete(&mut db).to(false);
    assert!(
        !pdx_analysis::mutation_sites(&db, p)
            .iter()
            .any(|s| s.family == pdx_analysis::ReferenceFamily::EventTarget)
    );
}

#[test]
fn imported_slot_links_missing_in_the_consumer_are_uncertain() {
    let mut db = Database::default();
    let source = event(
        "probe.1",
        "immediate = { country_event = { id = probe.2 scopes = { from = from.owner } } }",
    );
    let base = project(&db, &[(EVENTS, &source), (ACTIONS, ROOT)]);
    let vanilla = facts(&db, base);
    let reader = event(
        "probe.2",
        "immediate = {
        from = { save_event_target_as = home }
        event_target:home = { set_planet_flag = wrong }
    }",
    );
    let p = project(&db, &[(EVENTS, &reader)]);
    let rules = pdx_rules::Rules::load(&[(
        "test.cwt",
        "
        types = { type[event] = { path = game/events name_field = id } }
        event = { id = scalar immediate = { from = { save_event_target_as = scalar } } }
    ",
    )])
    .unwrap();
    p.set_rules(&mut db).to(rules.into());
    p.set_vanilla(&mut db).to(Some(vanilla.into()));
    assert_eq!(counts(&db, p), (0, 1, 0));
}

#[test]
fn an_uncalled_target_template_counts_as_uncertain() {
    let db = Database::default();
    let p = project(
        &db,
        &[(
            EFFECTS,
            "inspect = { event_target:site_$ID$ = { set_country_flag = test } }",
        )],
    );
    assert_eq!(counts(&db, p), (0, 1, 0));
    assert!(diagnostics(&db, p).is_empty());
}

#[test]
fn vanilla_only_counts_use_the_reaching_writers() {
    let mut db = Database::default();
    let base = project(
        &db,
        &[(
            EFFECTS,
            "mark = { save_event_target_as = home save_event_target_as = detached }",
        )],
    );
    let text = event(
        "probe.1",
        "immediate = {
        mark = yes event_target:home = { set_country_flag = seen }
    }",
    ) + &event(
        "other.1",
        "trigger = { exists = event_target:detached } immediate = { save_event_target_as = home }",
    );
    let p = project(&db, &[(EVENTS, &text), (ACTIONS, ROOT)]);
    let vanilla = facts(&db, base);
    p.set_vanilla(&mut db).to(Some(vanilla.into()));
    assert_eq!(pdx_analysis::vanilla_target_uses(&db, p), 1);
    let file = p.files(&db)[0];
    file.set_text(&mut db).to(text
        .replace("mark = yes", "save_event_target_as = home")
        .into());
    assert_eq!(pdx_analysis::vanilla_target_uses(&db, p), 0);
}

#[test]
fn a_deferred_fleet_action_has_no_proven_incoming_chain() {
    let db = Database::default();
    let text = event(
        "probe.1",
        "immediate = {
        every_owned_fleet = {
            queue_actions = { repeat = { find_closest_system = {
                trigger = { id = probe.1.trigger.1 exists = event_target:unseen }
            } } }
        }
        if = { limit = { exists = event_target:also_missing } }
    }",
    );
    let p = project(&db, &[(EVENTS, &text), (ACTIONS, ROOT)]);
    let missing: Vec<_> = diagnostics(&db, p)
        .iter()
        .filter(|e| e.code == Code::UnknownReference)
        .map(|e| &text[e.location.range.clone()])
        .collect();
    assert_eq!(missing, ["also_missing"]);
    assert_eq!(counts(&db, p), (0, 1, 1));
}

#[test]
fn scalar_scope_parameters_are_read_in_body_order() {
    let db = Database::default();
    let text = event(
        "probe.1",
        "immediate = { apply = { TARGET = event_target:home } }",
    );
    let effects = "apply = {
        if = { limit = { exists = $TARGET$ } }
        save_event_target_as = home
    }";
    let p = project(&db, &[(EVENTS, &text), (EFFECTS, effects), (ACTIONS, ROOT)]);
    let [error] = diagnostics(&db, p).as_slice() else {
        panic!("{:?}", diagnostics(&db, p))
    };
    assert_eq!(error.code, Code::UnknownReference);
    assert_eq!(&text[error.location.range.clone()], "home");
    assert_eq!(counts(&db, p), (0, 0, 1));
}

#[test]
fn branching_wrappers_reuse_calls_without_losing_a_referenced_previous_slot() {
    use std::fmt::Write;
    let db = Database::default();
    let mut effects =
        String::from("step_0 = { event_target:home = { set_country_flag = wrong } }\n");
    for i in 1..=24 {
        let prior = i - 1;
        writeln!(effects,"step_{i} = {{ root = {{ step_{prior} = yes }} root.capital_scope = {{ step_{prior} = yes }} }}").unwrap();
    }
    let text = event(
        "probe.1",
        "immediate = { capital_scope = { save_event_target_as = home } step_24 = yes }",
    );
    let p = project(&db, &[(EVENTS, &text), (EFFECTS, &effects)]);
    mismatch(diagnostics(&db, p), &effects, "set_country_flag", "colony");

    let effects = "outer = { root = { root = { inner = yes } } } inner = { prevprev = { save_event_target_as = home } }";
    let text = event(
        "probe.1",
        "immediate = {
        if = { limit = { is_ai = no } root = { outer = yes } }
        else = { capital_scope = { outer = yes } }
        event_target:home = { set_country_flag = wrong }
    }",
    );
    let p = project(&db, &[(EVENTS, &text), (EFFECTS, effects)]);
    mismatch(diagnostics(&db, p), &text, "set_country_flag", "colony");
}

#[test]
fn the_example_also_works_where_the_rules_allow_these_commands_in_immediate() {
    // The bundled game gives is_ai and is_capital trigger roles. This
    // fixture tests the example's exact placement under explicit rules.
    let rules = pdx_rules::Rules::load(&[(
        "example.cwt",
        r#"
        types = {
            type[event] = {
                path = "game/events"
                name_field = id
                ## group = event_type
                ## type_key_filter = country_event
                ## push_scope = country
                subtype[country] = {}
            }
        }
        links = { capital_scope = { input_scopes = { country } output_scope = colony } }
        event = { id = scalar immediate = { alias_name[effect] = alias_match_left[effect] } }
        alias[effect:scope_field] = { alias_name[effect] = alias_match_left[effect] }
        alias[effect:save_event_target_as] = value_set[event_target]
        alias[effect:country_event] = { id = <event> }
        ## scopes = country
        alias[effect:is_ai] = bool
        ## scopes = colony
        alias[effect:is_capital] = bool
    "#,
    )])
    .unwrap();
    let mut db = Database::default();
    let text = "country_event = { id = probe.1 immediate = {
        capital_scope = { save_event_target_as = target } country_event = { id = probe.2 }
    } }
    country_event = { id = probe.2 immediate = { event_target:target = { is_capital = yes } } }
    country_event = { id = other.1 immediate = {
        save_event_target_as = target event_target:target = { is_ai = no }
    } }";
    let file = File::new(&db, EVENTS.into(), text.into());
    let p = Project::builder("src/mod.pdx".into(), vec![file], rules.into())
        .complete(true)
        .new(&db);
    assert!(diagnostics(&db, p).is_empty(), "{:?}", diagnostics(&db, p));
    assert_eq!(counts(&db, p), (2, 0, 0));
    let bad = text.replace("is_capital = yes", "is_ai = no");
    file.set_text(&mut db).to(bad.clone().into());
    mismatch(diagnostics(&db, p), &bad, "is_ai", "colony");
}

#[test]
fn moving_a_save_across_a_fire_and_replacing_a_dependency_match_fresh_analysis() {
    let mut db = Database::default();
    let reader = event(
        "probe.2",
        "trigger = { event_target:home = { is_ai = no } }",
    );
    let before = event(
        "probe.1",
        "immediate = { mark = yes country_event = { id = probe.2 } }",
    );
    let after = event(
        "probe.1",
        "immediate = { country_event = { id = probe.2 } mark = yes }",
    );
    let colony = "mark = { capital_scope = { save_event_target_as = home } }";
    let country = "mark = { save_event_target_as = home }";
    let files = |sender| {
        [
            (ACTIONS, ROOT),
            ("events/sender.txt", sender),
            (EVENTS, reader.as_str()),
        ]
    };
    let dep = |db: &Database, body: &str| {
        vec![(
            "dep".into(),
            facts(db, project(db, &[(EFFECTS, body)])).into(),
        )]
    };
    let p = project(&db, &files(&before));
    let file = p.files(&db)[1];
    for (sender, script, code) in [
        (&before, colony, Some(Code::ScopeMismatch)),
        (&after, colony, Some(Code::UnknownReference)),
        (&before, country, None),
        (&before, colony, Some(Code::ScopeMismatch)),
    ] {
        let dependencies = dep(&db, script);
        p.set_dependencies(&mut db).to(dependencies);
        file.set_text(&mut db).to(sender.as_str().into());
        let fresh = Database::default();
        let compare = project(
            &fresh,
            &[
                files(sender)[0],
                files(sender)[1],
                files(sender)[2],
                (EFFECTS, script),
            ],
        );
        assert_eq!(diagnostics(&db, p), diagnostics(&fresh, compare));
        assert_eq!(counts(&db, p), counts(&fresh, compare));
        assert_eq!(diagnostics(&db, p).first().map(|d| d.code), code);
    }
}

#[test]
fn two_parameters_can_read_the_same_name_on_opposite_sides_of_a_save() {
    let db = Database::default();
    let effects = "apply = {
        $EARLY$ = { set_country_flag = valid }
        capital_scope = { save_event_target_as = home }
        $LATE$ = { set_planet_flag = valid }
    }
    relay = { apply = { EARLY = $A$ LATE = $B$ } }";
    for call in [
        "apply = { EARLY = event_target:home LATE = event_target:home }",
        "relay = { A = event_target:home B = event_target:home }",
    ] {
        let text = event(
            "probe.1",
            &format!("immediate = {{ save_event_target_as = home {call} }}"),
        );
        let p = project(&db, &[(EVENTS, &text), (EFFECTS, effects), (ACTIONS, ROOT)]);
        let errors = diagnostics(&db, p);
        assert_eq!(
            errors.iter().map(|d| d.code).collect::<Vec<_>>(),
            [Code::EventTargetOverwrite],
            "{call} {errors:?}"
        );
        assert_eq!(counts(&db, p), (2, 0, 0));
    }
}

#[test]
fn provisional_global_conflicts_do_not_hide_an_acyclic_copy() {
    let db = Database::default();
    let text = event(
        "probe.1",
        "immediate = {
        save_global_event_target_as = source
        event_target:source = { save_global_event_target_as = shared }
    }",
    ) + &event(
        "other.1",
        "immediate = {
        save_event_target_as = shared
        event_target:shared = { save_global_event_target_as = published }
    }",
    ) + &event(
        "other.2",
        "trigger = { event_target:published = { is_capital = yes } }",
    );
    let p = project(&db, &[(EVENTS, &text)]);
    mismatch(diagnostics(&db, p), &text, "is_capital", "country");
    assert_eq!(counts(&db, p), (3, 0, 0));
}

#[test]
fn a_target_can_supply_an_explicit_from_override() {
    let db = Database::default();
    let text = event(
        "probe.1",
        "immediate = {
        capital_scope = { save_event_target_as = home }
        country_event = { id = probe.2 scopes = { from = event_target:home } }
    }",
    ) + &event(
        "probe.2",
        "immediate = {
        from = { save_event_target_as = copied }
        event_target:copied = { set_country_flag = wrong }
    }",
    );
    let p = project(&db, &[(EVENTS, &text)]);
    mismatch(diagnostics(&db, p), &text, "set_country_flag", "colony");
}

#[test]
fn an_overwrite_must_be_incompatible_on_one_and_the_same_path() {
    let db = Database::default();
    let text = event(
        "probe.1",
        "immediate = {
        save_event_target_as = home
        country_event = { id = probe.2 }
    }",
    ) + &event(
        "probe.2",
        "immediate = { from = { save_event_target_as = home } }",
    )
        + "ship_event = { id = probe.3 hide_window = yes is_triggered_only = yes immediate = {
            save_event_target_as = home
            owner = { country_event = { id = probe.2 } }
        } }";
    let p = project(&db, &[(EVENTS, &text)]);
    assert!(diagnostics(&db, p).is_empty(), "{:?}", diagnostics(&db, p));
}

#[test]
fn exported_selector_identities_do_not_depend_on_source_offsets() {
    let db = Database::default();
    let source = "mark = {
        $SCOPE$ = { save_event_target_as = a }
        event_target:a = { save_event_target_as = b country_event = { id = probe.2 } }
    }";
    let moved = source
        .replace("    ", "          ")
        .replace("mark = {", "mark = {\n# inserted comment\n");
    let a = project(&db, &[(EFFECTS, source)]);
    let b = project(&db, &[(EFFECTS, &moved)]);
    assert_eq!(facts(&db, a).target_flow, facts(&db, b).target_flow);
}

#[test]
fn a_system_initializer_makes_only_its_potential_return_names_uncertain() {
    let db = Database::default();
    let source = event(
        "probe.1",
        "immediate = {
        capital_scope = { solar_system = {
            spawn_system = { min_distance >= 10 max_distance <= 20 initializer = choice }
        } }
        if = { limit = { exists = event_target:possible exists = event_target:unrelated } }
    }",
    );
    let init = "choice = { init_effect = { save_event_target_as = possible } }
        other = { init_effect = { save_event_target_as = unrelated } }";
    let p = project(
        &db,
        &[
            (EVENTS, &source),
            (ACTIONS, ROOT),
            ("common/solar_system_initializers/probe.txt", init),
        ],
    );
    let names: Vec<_> = diagnostics(&db, p)
        .iter()
        .filter(|d| d.code == Code::UnknownReference && d.location.path.to_str() == Some(EVENTS))
        .map(|d| &source[d.location.range.clone()])
        .collect();
    assert_eq!(names, ["unrelated"], "{:?}", diagnostics(&db, p));
    assert_eq!(counts(&db, p), (0, 1, 1));
}

#[test]
fn a_legacy_library_with_only_flat_saves_cannot_establish_a_local_scope() {
    let mut db = Database::default();
    let base = project(
        &db,
        &[(
            EFFECTS,
            "mark = { capital_scope = { save_event_target_as = home } }",
        )],
    );
    let mut library = facts(&db, base);
    library.target_flow = Default::default();
    let text = event(
        "probe.1",
        "trigger = { event_target:home = { is_ai = no } exists = event_target:other }",
    );
    let p = project(&db, &[(ACTIONS, ROOT), (EVENTS, &text)]);
    p.set_vanilla(&mut db).to(Some(library.into()));
    let [missing] = diagnostics(&db, p).as_slice() else {
        panic!("{:?}", diagnostics(&db, p))
    };
    assert_eq!(&text[missing.location.range.clone()], "other");
    assert_eq!(counts(&db, p), (0, 1, 1));
}

#[test]
fn a_computed_event_command_also_supplies_the_receivers_targets() {
    let db = Database::default();
    let effects = "send = { $KIND$_event = { id = probe.2 } }";
    let text = event(
        "probe.1",
        "immediate = {
        country_event = { id = probe.2 }
        capital_scope = { save_event_target_as = home }
        send = { KIND = country }
    }",
    ) + &event(
        "probe.2",
        "trigger = { event_target:home = { is_ai = no } }",
    );
    let p = project(&db, &[(ACTIONS, ROOT), (EVENTS, &text), (EFFECTS, effects)]);
    mismatch(diagnostics(&db, p), &text, "is_ai", "colony");
    assert_eq!(counts(&db, p), (1, 0, 0));
}

#[test]
fn a_fallback_cannot_replace_a_definitely_present_target() {
    let db = Database::default();
    for first in [
        "save_event_target_as = home",
        "if = { limit = { is_ai = yes } save_event_target_as = home }
         else = { save_event_target_as = home }",
    ] {
        let text = event(
            "probe.1",
            &format!(
                "immediate = {{
            {first}
            if = {{
                limit = {{ NOT = {{ exists = event_target:home }} }}
                capital_scope = {{ save_event_target_as = home }}
            }}
            event_target:home = {{ set_country_flag = seen }}
        }}"
            ),
        );
        let p = project(&db, &[(ACTIONS, ROOT), (EVENTS, &text)]);
        assert!(diagnostics(&db, p).is_empty(), "{:?}", diagnostics(&db, p));
        assert_eq!(counts(&db, p), (2, 0, 0));
    }
    let text = event(
        "probe.1",
        "immediate = {
        if = { limit = { is_ai = yes } save_event_target_as = home }
        if = {
            limit = { NOT = { exists = event_target:home } }
            capital_scope = { save_event_target_as = home }
        }
        event_target:home = { set_country_flag = wrong }
    }",
    );
    let p = project(&db, &[(ACTIONS, ROOT), (EVENTS, &text)]);
    mismatch(diagnostics(&db, p), &text, "set_country_flag", "colony");
}

#[test]
fn a_wrapped_fire_still_uses_the_event_root_for_from() {
    let db = Database::default();
    let effects =
        "relay = { forward_fire = yes } forward_fire = { country_event = { id = probe.2 } }";
    for (fire, effects) in [
        ("country_event = { id = probe.2 }", ""),
        ("relay = yes", effects),
    ] {
        let text = format!(
            "fleet_event = {{ id = probe.1 hide_window = yes is_triggered_only = yes
            immediate = {{ owner = {{ {fire} }} }}
        }}"
        ) + &event(
            "probe.2",
            "immediate = {
            from = { save_event_target_as = home }
            event_target:home = { set_country_flag = wrong }
        }",
        );
        let p = project(&db, &[(EVENTS, &text), (EFFECTS, effects)]);
        mismatch(diagnostics(&db, p), &text, "set_country_flag", "fleet");
    }
}

#[test]
fn computed_clears_break_overwrite_history() {
    let db = Database::default();
    let effects = "reset = { $CMD$ = home }";
    let text = event(
        "probe.1",
        "immediate = {
        save_global_event_target_as = home
        reset = { CMD = clear_global_event_target }
        capital_scope = { save_global_event_target_as = home }
    }",
    );
    let p = project(&db, &[(EVENTS, &text), (EFFECTS, effects)]);
    assert!(diagnostics(&db, p).is_empty(), "{:?}", diagnostics(&db, p));
}

#[test]
fn a_copy_preserves_the_association_between_saves_in_the_same_branch() {
    let db = Database::default();
    let text = event(
        "probe.1",
        "immediate = {
        if = { limit = { is_ai = yes }
            capital_scope = { save_event_target_as = home save_event_target_as = copy }
        } else = { save_event_target_as = home save_event_target_as = copy }
        event_target:copy = { save_event_target_as = home }
    }",
    );
    let p = project(&db, &[(ACTIONS, ROOT), (EVENTS, &text)]);
    assert!(diagnostics(&db, p).is_empty(), "{:?}", diagnostics(&db, p));
    let crossed = text
        .replace(
            "= home save_event_target_as = copy",
            "= home owner = { save_event_target_as = copy }",
        )
        .replacen(
            "else = { save_event_target_as = home owner",
            "else = { save_event_target_as = home capital_scope",
            1,
        );
    let p = project(&db, &[(ACTIONS, ROOT), (EVENTS, &crossed)]);
    let [warning] = diagnostics(&db, p).as_slice() else {
        panic!("{:?}", diagnostics(&db, p))
    };
    assert_eq!(warning.code, Code::EventTargetOverwrite);
    assert_eq!(warning.related.len(), 2);
}

#[test]
fn one_selector_argument_can_contain_two_different_target_reads() {
    let db = Database::default();
    let effects = "apply = { $TARGET$ = { set_country_flag = used } }";
    for selector in [
        "event_target:present.event_target:missing",
        "event_target:missing.event_target:present",
    ] {
        let text = event(
            "probe.1",
            &format!(
                "immediate = {{
            save_event_target_as = present
            apply = {{ TARGET = {selector} }}
        }}"
            ),
        );
        let p = project(&db, &[(ACTIONS, ROOT), (EVENTS, &text), (EFFECTS, effects)]);
        let [error] = diagnostics(&db, p).as_slice() else {
            panic!("{:?}", diagnostics(&db, p))
        };
        assert_eq!(error.code, Code::UnknownReference);
        assert_eq!(&text[error.location.range.clone()], "missing");
        assert_eq!(counts(&db, p), (1, 0, 1));
    }
}

#[test]
fn a_computed_clear_can_use_a_variable_for_the_name() {
    let db = Database::default();
    let effects = "@target = home reset = { $CMD$ = @target }";
    let text = event(
        "probe.1",
        "immediate = {
        save_global_event_target_as = home
        reset = { CMD = clear_global_event_target }
        capital_scope = { save_global_event_target_as = home }
    }",
    );
    let p = project(&db, &[(EVENTS, &text), (EFFECTS, effects)]);
    assert!(diagnostics(&db, p).is_empty(), "{:?}", diagnostics(&db, p));
}

#[test]
fn branch_types_stay_paired_across_script_arguments_and_intermediate_copies() {
    let db = Database::default();
    let effects = "apply = { $TARGET$ = { remember = yes } }
        remember = { save_event_target_as = home }";
    for copy in [
        "apply = { TARGET = event_target:copy }",
        "event_target:copy = { remember = yes }",
        "event_target:copy = { save_event_target_as = next } event_target:next = { save_event_target_as = home }",
    ] {
        let text = event(
            "probe.1",
            &format!(
                "immediate = {{
            if = {{ limit = {{ is_ai = yes }}
                capital_scope = {{ save_event_target_as = home save_event_target_as = copy }}
            }} else = {{ save_event_target_as = home save_event_target_as = copy }}
            {copy}
        }}"
            ),
        );
        let p = project(&db, &[(ACTIONS, ROOT), (EVENTS, &text), (EFFECTS, effects)]);
        assert!(
            diagnostics(&db, p).is_empty(),
            "{copy}, {:?}",
            diagnostics(&db, p)
        );
    }
}

#[test]
fn a_possible_computed_fire_keeps_its_receiver_open() {
    let db = Database::default();
    let text = event(
        "probe.1",
        "immediate = {
        country_event = { id = probe.2 }
        country_event = { id = probe.3 }
    }",
    ) + &event("probe.2", "trigger = { exists = event_target:unknown }")
        + &event("probe.3", "trigger = { exists = event_target:absent }");
    let script = "send = { $KIND$_event = { id = probe.2 } }";
    let p = project(&db, &[(ACTIONS, ROOT), (EVENTS, &text), (EFFECTS, script)]);
    let [error] = diagnostics(&db, p).as_slice() else {
        panic!("{:?}", diagnostics(&db, p))
    };
    assert_eq!(error.code, Code::UnknownReference);
    assert_eq!(&text[error.location.range.clone()], "absent");
    assert_eq!(counts(&db, p), (0, 1, 1));
}

#[test]
fn a_whole_event_command_as_a_parameter_can_fire_a_known_id() {
    let db = Database::default();
    let text = event(
        "probe.1",
        "immediate = {
        capital_scope = { save_event_target_as = home }
        send = { COMMAND = country_event }
    }",
    ) + &event(
        "probe.2",
        "trigger = { event_target:home = { is_ai = no } }",
    );
    let script = "send = { $COMMAND$ = { id = probe.2 } }";
    let p = project(&db, &[(ACTIONS, ROOT), (EVENTS, &text), (EFFECTS, script)]);
    assert_eq!(counts(&db, p), (1, 0, 0), "{:?}", diagnostics(&db, p));
    mismatch(diagnostics(&db, p), &text, "is_ai", "colony");
}

#[test]
fn a_variable_can_supply_a_save_name_but_the_diagnostic_points_to_the_operand() {
    let db = Database::default();
    let text = String::from("@key = home_world\n")
        + &event(
            "probe.1",
            "immediate = {
        capital_scope = { save_event_target_as = @key }
        event_target:home_world = { set_planet_flag = good }
        save_event_target_as = home_world
    }",
        );
    let p = project(&db, &[(ACTIONS, ROOT), (EVENTS, &text)]);
    let [warning] = diagnostics(&db, p).as_slice() else {
        panic!("{:?}", diagnostics(&db, p))
    };
    assert_eq!(warning.code, Code::EventTargetOverwrite);
    assert_eq!(&text[warning.related[0].range.clone()], "@key");
    assert_eq!(counts(&db, p), (1, 0, 0));
}

#[test]
fn declared_targets_type_handwritten_reads_without_a_save() {
    let mut db = Database::default();
    let text = event(
        "probe.1",
        "trigger = { event_target:site = { is_ai = no } }",
    );
    let p = project(
        &db,
        &[
            ("src/mod.pdx", "module = types"),
            (
                "src/types.pdx",
                "event_target = { name = site scope = planet }",
            ),
            (EVENTS, &text),
        ],
    );
    mismatch(diagnostics(&db, p), &text, "is_ai", "planet");
    assert!(pdx_analysis::definitions(&db, p).output.is_empty());
    let file = p.files(&db)[1];
    file.set_text(&mut db)
        .to("event_target = { name = site scope = country }".into());
    assert!(diagnostics(&db, p).is_empty());
}

#[test]
fn declarations_check_both_kinds_of_save_and_override_inference() {
    let db = Database::default();
    let declaration = "event_target = { name = site scope = planet }";
    let text = event(
        "probe.1",
        "immediate = {
        save_event_target_as = site
        capital_scope = { save_global_event_target_as = site }
        event_target:site = { is_ai = no }
    }",
    );
    let p = project(&db, &[("src/mod.pdx", declaration), (EVENTS, &text)]);
    let errors = diagnostics(&db, p);
    assert_eq!(errors.len(), 3, "{errors:?}");
    let mut errors = errors.clone();
    errors.sort_by_key(|e| e.location.range.start);
    for (error, ty) in errors[..2].iter().zip(["country", "colony"]) {
        assert_eq!(error.code, Code::EventTargetScopeMismatch);
        assert!(error.arguments.contains(&Argument::ScopeType(ty.into())));
        assert_eq!(error.severity, Severity::Error);
        assert_eq!(&text[error.location.range.clone()], "site");
        assert_eq!(error.related.len(), 1);
        assert_eq!(error.related[0].path, std::path::Path::new("src/mod.pdx"));
        assert_eq!(&declaration[error.related[0].range.clone()], "site");
    }
    mismatch(&errors[2..], &text, "is_ai", "planet");
}

#[test]
fn target_declarations_require_both_fields() {
    for fields in ["scope = country", "name = site"] {
        let db = Database::default();
        let text = format!("event_target = {{ {fields} }}");
        let p = project(&db, &[("src/mod.pdx", &text)]);
        let errors = diagnostics(&db, p);
        assert_eq!(errors.len(), 1);
        assert_eq!(errors[0].code, Code::InvalidEventTarget);
    }
}

#[test]
fn declared_local_overwrite_reports_only_the_incompatible_save() {
    let db = Database::default();
    let text = event(
        "probe.1",
        "immediate = {
        save_event_target_as = site
        capital_scope = { save_event_target_as = site }
        event_target:site = { set_country_flag = seen }
    }",
    );
    let p = project(
        &db,
        &[
            (
                "src/mod.pdx",
                "event_target = { name = site scope = country }",
            ),
            (EVENTS, &text),
        ],
    );
    let errors = diagnostics(&db, p);
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(errors[0].code, Code::EventTargetScopeMismatch);
    assert_eq!(errors[0].location.range.start, text.find("site }").unwrap());
}

#[test]
fn only_a_definite_save_makes_a_declared_target_fallback_unreachable() {
    let db = Database::default();
    let declaration = "event_target = { name = home scope = country }";
    for (first, reachable) in [
        ("", true),
        (
            "if = { limit = { is_ai = yes } save_event_target_as = home }",
            true,
        ),
        ("save_event_target_as = home", false),
        (
            "clear_global_event_target = home save_global_event_target_as = home",
            false,
        ),
    ] {
        let text = event(
            "probe.1",
            &format!(
                "immediate = {{
            {first}
            if = {{
                limit = {{ NOT = {{ exists = event_target:home }} }}
                capital_scope = {{ save_event_target_as = home }}
            }}
        }}"
            ),
        );
        let p = project(
            &db,
            &[
                ("src/mod.pdx", declaration),
                (ACTIONS, ROOT),
                (EVENTS, &text),
            ],
        );
        let errors = diagnostics(&db, p);
        assert_eq!(errors.len(), usize::from(reachable), "{first}: {errors:?}");
        if reachable {
            assert_eq!(errors[0].code, Code::EventTargetScopeMismatch);
        }
    }
}

#[test]
fn written_defaults_supply_local_event_target_names() {
    let db = Database::default();
    let effects = "scripted_effect mark_home<colony>(TARGET: token = my_home) { save_event_target_as = $TARGET$ }";
    let text = event(
        "probe.1",
        "immediate = {
            capital_scope = { mark_home = {} }
            event_target:my_home = { set_country_flag = wrong }
        }",
    );
    let p = project(
        &db,
        &[(ACTIONS, ROOT), (EVENTS, &text), ("src/mod.pdx", effects)],
    );
    mismatch(diagnostics(&db, p), &text, "set_country_flag", "colony");
    assert!(!format!("{:?}", facts(&db, p).target_flow).contains("|my_home"));
}

#[test]
fn named_event_arguments_carry_the_same_targets_as_explicit_ids() {
    let db = Database::default();
    for id in ["signal", "probe.2"] {
        let source = format!(
            "{ROOT}
            fire: scripted_effect = {{ country_event = {{ id = $WHICH$ }} }}
            country_event = {{
                id = probe.1 hide_window = yes is_triggered_only = yes
                immediate = {{
                    capital_scope = {{ save_event_target_as = site }}
                    fire = {{ WHICH = {id} }}
                }}
            }}
            signal: country_event = {{
                id = probe.2 hide_window = yes is_triggered_only = yes
                trigger = {{ event_target:site = {{ is_ai = yes }} }}
            }}"
        );
        let p = project(&db, &[("src/mod.pdx", &source)]);
        mismatch(diagnostics(&db, p), &source, "is_ai", "colony");
    }
}

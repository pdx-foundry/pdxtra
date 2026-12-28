use pdx_analysis::{
    Argument, Code, Database, Diagnostic, Facts, File, ParameterType, Project, Required,
    ScriptParameter, Setter, diagnostics, facts, scope::ScopeType,
};

const EFFECTS: &str = "common/scripted_effects/probe.txt";
const TRIGGERS: &str = "common/scripted_triggers/probe.txt";
const START: (&str, &str) = (
    "common/on_actions/start.txt",
    "on_game_start_country = { events = { probe.1 } }",
);
const EVENTS: &str = "events/probe.txt";
const PROBE: &str = r#"
    probe_each_planet = {
        capital_scope = {
            if = {
                limit = { $CONDITION$ }
                $ACTION$
            }
        }
    }
"#;

fn project(db: &Database, files: &[(&str, &str)]) -> Project {
    let files = files
        .iter()
        .map(|(path, text)| File::new(db, (*path).into(), (*text).into()))
        .collect();
    Project::builder("src/mod.pdx".into(), files, pdx_rules::bundled())
        .complete(true)
        .new(db)
}

fn country(body: &str) -> String {
    format!("country_event = {{ id = probe.1 is_triggered_only = yes hide_window = yes {body} }}")
}

fn locations<'a>(errors: &[Diagnostic], text: &'a str) -> Vec<(Code, &'a str)> {
    errors
        .iter()
        .map(|error| {
            assert_eq!(error.location.path.to_str(), Some(EVENTS), "{error:?}");
            (error.code, &text[error.location.range.clone()])
        })
        .collect()
}

#[test]
fn quoted_commands_run_at_the_insertion_site() {
    let db = Database::default();
    let caller = country(
        r#"immediate = {
        probe_each_planet = {
            CONDITION = "is_capital = yes"
            ACTION = "set_country_flag = probe_done"
        }
    }"#,
    );
    let p = project(&db, &[(EFFECTS, PROBE), (EVENTS, &caller)]);
    let errors = diagnostics(&db, p);
    assert_eq!(
        locations(errors, &caller),
        [(Code::ScopeMismatch, "set_country_flag")]
    );
    assert_eq!(
        errors[0].arguments,
        [
            Argument::FieldName("set_country_flag".into()),
            Argument::ExpectedForm("country".into()),
            Argument::ScopeType("colony".into()),
        ]
    );
    let [site] = errors[0].related.as_slice() else {
        panic!("{errors:?}")
    };
    assert_eq!(site.path.to_str(), Some(EFFECTS));
    assert_eq!(&PROBE[site.range.clone()], "$ACTION$");
}

#[test]
fn syntax_errors_stay_inside_one_argument() {
    let db = Database::default();
    let caller = country(
        r#"immediate = {
        probe_each_planet = { CONDITION = "is_capital = " ACTION = "set_country_flag = x" }
        probe_each_planet = { CONDITION = "is_capitol = yes" ACTION = "set_planet_flag = y" }
    }"#,
    );
    let p = project(&db, &[(EFFECTS, PROBE), (EVENTS, &caller)]);
    let errors = diagnostics(&db, p);
    assert_eq!(errors.len(), 3, "{errors:?}");
    assert_eq!(errors[0].code, Code::MissingValue);
    let start = caller.find("is_capital").unwrap();
    assert!((start..=start + "is_capital = ".len()).contains(&errors[0].location.range.start));
    assert_eq!(
        locations(&errors[1..], &caller),
        [
            (Code::ScopeMismatch, "set_country_flag"),
            (Code::UnknownReference, "is_capitol"),
        ]
    );
    assert!(
        errors[2]
            .arguments
            .contains(&Argument::SuggestedId("is_capital".into()))
    );
}

#[test]
fn reference_data_enables_name_checks_without_changing_scope_checks() {
    let mut db = Database::default();
    let caller = country(
        r#"immediate = {
        probe_each_planet = { CONDITION = "is_capitol = yes" ACTION = "set_country_flag = x" }
    }"#,
    );
    let p = project(&db, &[(EFFECTS, PROBE), (EVENTS, &caller)]);
    p.set_complete(&mut db).to(false);
    assert_eq!(
        locations(diagnostics(&db, p), &caller),
        [(Code::ScopeMismatch, "set_country_flag")]
    );
    p.set_vanilla(&mut db).to(Some(Facts::default().into()));
    assert_eq!(
        locations(diagnostics(&db, p), &caller),
        [
            (Code::UnknownReference, "is_capitol"),
            (Code::ScopeMismatch, "set_country_flag"),
        ]
    );
}

#[test]
fn each_use_checks_the_same_argument_in_its_own_context() {
    let db = Database::default();
    let body = r#"twice = {
        $ACTION$
        capital_scope = { $ACTION$ }
    }"#;
    let caller = country(
        r#"immediate = {
        twice = { ACTION = "set_country_flag = c set_planet_flag = p typo = yes" }
    }"#,
    );
    let p = project(&db, &[(EFFECTS, body), (EVENTS, &caller)]);
    let errors = diagnostics(&db, p);
    assert_eq!(errors.len(), 3, "{errors:?}");
    for (command, found, site) in [
        ("set_planet_flag", "country", body.find("$ACTION$")),
        ("set_country_flag", "colony", body.rfind("$ACTION$")),
    ] {
        let error = errors
            .iter()
            .find(|d| &caller[d.location.range.clone()] == command)
            .unwrap();
        assert_eq!(error.code, Code::ScopeMismatch);
        assert!(error.arguments.contains(&Argument::ScopeType(found.into())));
        assert_eq!(error.related[0].range.start, site.unwrap());
    }
    assert!(locations(errors, &caller).contains(&(Code::UnknownReference, "typo")));
}

#[test]
fn trigger_arguments_check_fields_values_and_references_but_text_stays_text() {
    let db = Database::default();
    let caller = country(
        r#"
        trigger = { test_condition = { CONDITION = "is_ai = maybe has_technology = tech_missing" } }
        immediate = {
            do_action = {
                TEXT = "not_a_command = "
                ACTION = "give_technology = { message = sometimes bogus = yes }"
            }
            do_action = { TEXT = ok ACTION = { bogus = yes } }
        }"#,
    );
    let p = project(
        &db,
        &[
            (TRIGGERS, "test_condition = { $CONDITION$ }"),
            (EFFECTS, "do_action = { log = $TEXT$ $ACTION$ }"),
            (EVENTS, &caller),
        ],
    );
    assert_eq!(
        locations(diagnostics(&db, p), &caller),
        [
            (Code::InvalidValue, "maybe"),
            (Code::UnknownReference, "tech_missing"),
            (Code::InvalidValue, "sometimes"),
            (Code::UnknownField, "bogus"),
            (Code::MissingField, "give_technology"),
        ]
    );
}

#[test]
fn a_signature_alone_checks_all_library_insertion_scopes() {
    let mut db = Database::default();
    let mut library = Facts::default();
    let script = library
        .script_signatures
        .entry("scripted_effect".into())
        .or_default()
        .entry("from_library".into())
        .or_default();
    script.parameters.insert(
        "ACTION".into(),
        ScriptParameter {
            ty: ParameterType::Effect(ScopeType::Types(["country".into(), "colony".into()].into())),
            required: Required::Always,
        },
    );
    let caller = country(
        r#"immediate = {
        from_library = { ACTION = "set_country_flag = x" }
    }"#,
    );
    let p = project(&db, &[(EVENTS, &caller)]);
    p.set_vanilla(&mut db).to(Some(library.into()));
    let errors = diagnostics(&db, p);
    assert_eq!(
        locations(errors, &caller),
        [(Code::ScopeMismatch, "set_country_flag")]
    );
    assert!(
        errors[0]
            .arguments
            .contains(&Argument::ScopeType("colony".into()))
    );
    assert!(
        errors[0]
            .arguments
            .contains(&Argument::Library("vanilla".into()))
    );
    assert!(errors[0].related.is_empty());
}

#[test]
fn forwarded_script_keeps_the_scope_stack_across_a_library_boundary() {
    let mut db = Database::default();
    let library = project(&db, &[(EFFECTS, PROBE)]);
    let library = facts(&db, library);
    let body = r#"wrapper = {
        probe_each_planet = { CONDITION = "is_capital = yes" ACTION = $RUN$ }
    }"#;
    let caller = country(
        r#"immediate = {
        wrapper = {
            RUN = "prev = { set_country_flag = ok set_ship_flag = bad }
                   root = { set_country_flag = ok }
                   set_planet_flag = ok"
        }
    }"#,
    );
    let p = project(&db, &[(EFFECTS, body), (EVENTS, &caller)]);
    p.set_dependencies(&mut db)
        .to(vec![("support".into(), library.into())]);
    let errors = diagnostics(&db, p);
    assert_eq!(
        locations(errors, &caller),
        [(Code::ScopeMismatch, "set_ship_flag")]
    );
    assert!(
        errors[0]
            .arguments
            .contains(&Argument::ScopeType("country".into()))
    );
}

#[test]
fn outer_parameters_defer_only_the_checks_that_depend_on_them() {
    let db = Database::default();
    let body = format!(
        r#"{PROBE}
        wrapper = {{
            probe_each_planet = {{
                CONDITION = "is_capital = $VALUE$ $CHECK$ = yes is_capitol = yes"
                ACTION = "set_planet_flag = $FLAG$ $MORE$"
            }}
        }}
    "#
    );
    let p = project(&db, &[(EFFECTS, &body)]);
    let errors = diagnostics(&db, p);
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(errors[0].code, Code::UnknownReference);
    assert_eq!(&body[errors[0].location.range.clone()], "is_capitol");
}

#[test]
fn guards_enable_only_the_selected_insertion() {
    let db = Database::default();
    let body = r#"guarded = {
        [[CAPITAL] capital_scope = { $ACTION$ } ]
        [[!CAPITAL] $ACTION$ ]
    }"#;
    let caller = country(
        r#"immediate = {
        guarded = { CAPITAL = no ACTION = "set_country_flag = a" }
        guarded = { CAPITAL = yes ACTION = "set_planet_flag = b" }
        guarded = { CAPITAL = yes ACTION = "set_country_flag = c" }
    }"#,
    );
    let p = project(&db, &[(EFFECTS, body), (EVENTS, &caller)]);
    let errors = diagnostics(&db, p);
    assert_eq!(
        locations(errors, &caller),
        [(Code::ScopeMismatch, "set_country_flag")]
    );
    assert_eq!(
        errors[0].location.range.start,
        caller.rfind("set_country_flag").unwrap()
    );
    assert_eq!(
        errors[0].related[0].range.start,
        body.find("$ACTION$").unwrap()
    );
}

#[test]
fn escaped_quotes_preserve_offsets_and_nested_calls_use_the_inserted_scope() {
    let db = Database::default();
    let body = format!(
        r#"{PROBE}
        needs_country = {{ set_country_flag = $FLAG$ }}
    "#
    );
    let caller = country(
        r#"immediate = {
        probe_each_planet = {
            CONDITION = "is_capital = yes"
            ACTION = "log = \"λ\" needs_country = {}"
        }
    }"#,
    );
    let p = project(&db, &[(EFFECTS, &body), (EVENTS, &caller)]);
    let errors = diagnostics(&db, p);
    assert_eq!(
        locations(errors, &caller),
        [
            (Code::ScopeMismatch, "needs_country"),
            (Code::MissingArgument, "needs_country"),
        ]
    );
    assert!(
        errors[0]
            .related
            .iter()
            .any(|site| &body[site.range.clone()] == "$ACTION$")
    );
}

#[test]
fn supplied_names_join_the_normal_reference_checks() {
    let db = Database::default();
    let body = r#"run = { $ACTION$ }"#;
    let caller = country(
        r#"
        trigger = { has_country_flag = from_script }
        immediate = {
            run = { ACTION = "set_country_flag = from_script
                                if = { limit = { has_country_flag = still_missing } }" }
        }
    "#,
    );
    let p = project(&db, &[(EFFECTS, body), (EVENTS, &caller)]);
    assert_eq!(
        locations(diagnostics(&db, p), &caller),
        [(Code::UnknownReference, "still_missing")]
    );
}

#[test]
fn a_quoted_script_can_pass_another_quoted_script() {
    let db = Database::default();
    let body = format!(
        r#"{PROBE}
        run = {{ $ACTION$ }}
    "#
    );
    let caller = country(
        r#"immediate = {
        run = { ACTION = "probe_each_planet = {
            CONDITION = \"is_capitol = yes\"
            ACTION = \"set_country_flag = bad\"
        }" }
    }"#,
    );
    let p = project(&db, &[(EFFECTS, &body), (EVENTS, &caller)]);
    assert_eq!(
        locations(diagnostics(&db, p), &caller),
        [
            (Code::UnknownReference, "is_capitol"),
            (Code::ScopeMismatch, "set_country_flag"),
        ]
    );
}

#[test]
fn nested_escaped_quotes_map_through_each_argument() {
    let db = Database::default();
    let caller = country(
        r#"immediate = {
            run = { ACTION = "run = { ACTION = \"log = \\\"λ\\\" bad_command = yes\" }" }
        }"#,
    );
    let p = project(&db, &[(EFFECTS, "run = { $ACTION$ }"), (EVENTS, &caller)]);
    assert_eq!(
        locations(diagnostics(&db, p), &caller),
        [(Code::UnknownReference, "bad_command")]
    );
}

#[test]
fn an_edit_to_the_body_moves_the_insertion_and_removes_the_mismatch() {
    let mut db = Database::default();
    let caller = country(
        r#"immediate = {
        run = { ACTION = "set_country_flag = ok" }
    }"#,
    );
    let p = project(
        &db,
        &[
            (EFFECTS, "run = { capital_scope = { $ACTION$ } }"),
            (EVENTS, &caller),
        ],
    );
    let file = p.files(&db)[0];
    assert_eq!(
        locations(diagnostics(&db, p), &caller),
        [(Code::ScopeMismatch, "set_country_flag")]
    );
    file.set_text(&mut db).to("run = { $ACTION$ }".into());
    assert!(diagnostics(&db, p).is_empty());
}

#[test]
fn an_inline_argument_points_back_to_the_supplied_command() {
    let db = Database::default();
    let caller = country(
        r#"immediate = {
        inline_script = { script = insert COMMAND = "log = \"λ\" set_country_flag = bad" }
    }"#,
    );
    let p = project(
        &db,
        &[
            (EFFECTS, PROBE),
            (
                "common/inline_scripts/insert.txt",
                r#"
            probe_each_planet = { CONDITION = "is_capital = yes" ACTION = "$COMMAND$" }
        "#,
            ),
            (EVENTS, &caller),
        ],
    );
    let errors = diagnostics(&db, p);
    assert_eq!(
        locations(errors, &caller),
        [(Code::ScopeMismatch, "set_country_flag")]
    );
    assert!(errors[0].related.iter().any(
        |site| site.path.to_str() == Some(EFFECTS) && &PROBE[site.range.clone()] == "$ACTION$"
    ));
}

#[test]
fn repeated_inline_calls_share_the_diagnostic_and_keep_both_call_sites() {
    let db = Database::default();
    let body = "run = { capital_scope = { $ACTION$ } }";
    let inline = r#"run = { ACTION = "set_country_flag = bad" }"#;
    let path = "common/inline_scripts/insert.txt";
    let caller = country("immediate = { inline_script = insert inline_script = insert }");
    let p = project(&db, &[(EFFECTS, body), (path, inline), (EVENTS, &caller)]);
    let [error] = diagnostics(&db, p).as_slice() else {
        panic!("{:?}", diagnostics(&db, p));
    };
    assert_eq!(error.code, Code::ScopeMismatch);
    assert_eq!(error.location.path.to_str(), Some(path));
    assert_eq!(&inline[error.location.range.clone()], "set_country_flag");
    let sites: Vec<_> = error
        .related
        .iter()
        .map(|s| (s.path.to_str().unwrap(), s.range.start))
        .collect();
    assert_eq!(
        sites,
        [
            (EVENTS, caller.find("inline_script").unwrap()),
            (EFFECTS, body.find("$ACTION$").unwrap()),
            (EVENTS, caller.rfind("inline_script").unwrap()),
        ]
    );
}

#[test]
fn a_self_guard_does_not_hide_a_known_error_alongside_a_parameter() {
    let db = Database::default();
    let body = r#"
        apply_if_present = { [[ACTION] $ACTION$ ] }
        wrapper = { apply_if_present = { ACTION = "set_country_flag = $FLAG$ unknown_command = yes" } }
    "#;
    let p = project(&db, &[(EFFECTS, body)]);
    let errors = diagnostics(&db, p);
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(errors[0].code, Code::UnknownReference);
    assert_eq!(&body[errors[0].location.range.clone()], "unknown_command");
}

#[test]
fn a_save_in_a_quoted_action_has_its_insertion_scope() {
    let db = Database::default();
    let caller = country(
        r#"immediate = {
        probe_each_planet = { CONDITION = "is_capital = yes" ACTION = "save_event_target_as = saved" }
        event_target:saved = { set_country_flag = bad }
    }"#,
    );
    let p = project(&db, &[START, (EFFECTS, PROBE), (EVENTS, &caller)]);
    let errors = diagnostics(&db, p);
    assert_eq!(
        locations(errors, &caller),
        [(Code::ScopeMismatch, "set_country_flag")]
    );
    assert!(
        errors[0]
            .arguments
            .contains(&Argument::ScopeType("colony".into()))
    );
}

#[test]
fn an_insertion_in_a_saved_target_uses_its_resolved_type() {
    let db = Database::default();
    let body = r#"
        run = { event_target:home = { $ACTION$ } }
        choose = { event_target:$TARGET$ = { $ACTION$ } }
        wrapper = { choose = { TARGET = home ACTION = $RUN$ } }
    "#;
    let caller = country(
        r#"immediate = {
            capital_scope = { save_event_target_as = home }
            run = { ACTION = "set_country_flag = bad" }
            choose = { TARGET = home ACTION = "set_planet_flag = good" }
            wrapper = { RUN = "set_country_flag = bad prev = { set_country_flag = good }" }
        }"#,
    );
    let p = project(&db, &[(EFFECTS, body), (EVENTS, &caller)]);
    let errors = diagnostics(&db, p);
    assert_eq!(
        locations(errors, &caller),
        [
            (Code::ScopeMismatch, "set_country_flag"),
            (Code::ScopeMismatch, "set_country_flag"),
        ]
    );
    for (error, site) in errors.iter().zip(["$ACTION$", "$RUN$"]) {
        assert!(
            error
                .arguments
                .contains(&Argument::ScopeType("colony".into()))
        );
        assert!(caller[error.location.range.start..].starts_with("set_country_flag = bad"));
        assert_eq!(&body[error.related[0].range.clone()], site);
    }
}

#[test]
fn quoted_values_use_caller_variables_and_report_missing_names() {
    let db = Database::default();
    let caller = format!(
        "@good = yes\n@bad = 2\n{}",
        country(
            r#"trigger = {
        check_it = { CONDITION = "is_ai = @good is_ai = @bad is_ai = @misspelled" }
    }"#
        )
    );
    let p = project(
        &db,
        &[(TRIGGERS, "check_it = { $CONDITION$ }"), (EVENTS, &caller)],
    );
    let actual = locations(diagnostics(&db, p), &caller);
    assert_eq!(actual.len(), 2, "{actual:?}");
    assert!(actual.contains(&(Code::UnknownReference, "misspelled")));
    assert!(actual.contains(&(Code::InvalidValue, "@bad")));
}

#[test]
fn nested_quotes_resolve_variables_in_the_nearest_visible_scope() {
    let db = Database::default();
    let caller = format!(
        "@ok = 7\n@number = 3\n{}",
        country(
            r#"immediate = {
                run = { ACTION = "
                    @ok = yes
                    @from_file = @number
                    if = { limit = { is_ai = yes } @local = 4
                        run = { ACTION = \"if = { limit = {
                            is_ai = @ok is_ai = @local is_ai = @from_file
                        } }\" }
                    }
                    run = { ACTION = \"if = { limit = { is_ai = @local } }\" }
                " }
                run = { ACTION = "if = { limit = { is_ai = @ok } }" }
            }"#,
        )
    );
    let p = project(&db, &[(EFFECTS, "run = { $ACTION$ }"), (EVENTS, &caller)]);
    let mut errors = diagnostics(&db, p).clone();
    errors.sort_by_key(|error| error.location.range.start);
    assert_eq!(
        locations(&errors, &caller),
        [
            (Code::InvalidValue, "@local"),
            (Code::InvalidValue, "@from_file"),
            (Code::UnknownReference, "local"),
            (Code::InvalidValue, "@ok"),
        ]
    );
    assert_eq!(errors[3].location.range.start, caller.rfind("@ok").unwrap());
}

#[test]
fn nested_quotes_inherit_variables_through_intermediate_calls() {
    let db = Database::default();
    let caller = country(
        r#"immediate = {
        run = { ACTION = "@ok = yes run = { ACTION = \"run = {
            ACTION = \\\"if = { limit = { is_ai = @ok } }\\\"
        }\" }" }
    }"#,
    );
    let p = project(&db, &[(EFFECTS, "run = { $ACTION$ }"), (EVENTS, &caller)]);
    assert!(diagnostics(&db, p).is_empty(), "{:?}", diagnostics(&db, p));
}

#[test]
fn guarded_quoted_calls_keep_setters_and_defer_dependent_name_reads() {
    let db = Database::default();
    let body = r#"
        run = { $ACTION$ }
        read_flag = { if = { limit = { has_country_flag = $FLAG$ } } }
        wrapper = {
            [[ON] run = { ACTION = "
                set_country_flag = possible
                if = { limit = { has_country_flag = absent } }
                read_flag = { FLAG = from_call }
                run = { ACTION = \"if = { limit = { has_country_flag = nested } }\" }
            " } ]
        }
    "#;
    let caller = country(
        r#"
        trigger = { has_country_flag = possible }
        immediate = {
            wrapper = { ON = no }
            run = { ACTION = "if = { limit = { has_country_flag = unguarded } }" }
        }
    "#,
    );
    let p = project(&db, &[(EFFECTS, body), (EVENTS, &caller)]);
    assert_eq!(
        locations(diagnostics(&db, p), &caller),
        [(Code::UnknownReference, "unguarded")]
    );
}

#[test]
fn forwarding_a_signature_only_parameter_keeps_the_library_scope() {
    let mut db = Database::default();
    let mut library = Facts::default();
    let script = library
        .script_signatures
        .entry("scripted_effect".into())
        .or_default()
        .entry("from_library".into())
        .or_default();
    script.parameters.insert(
        "ACTION".into(),
        ScriptParameter {
            ty: ParameterType::Effect(ScopeType::single("colony")),
            required: Required::Always,
        },
    );
    let body = "wrapper = { from_library = { ACTION = $RUN$ } }";
    let caller = country(r#"immediate = { wrapper = { RUN = "set_country_flag = bad" } }"#);
    let p = project(&db, &[(EFFECTS, body), (EVENTS, &caller)]);
    p.set_vanilla(&mut db).to(Some(library.into()));
    let errors = diagnostics(&db, p);
    assert_eq!(
        locations(errors, &caller),
        [(Code::ScopeMismatch, "set_country_flag")]
    );
    assert!(
        errors[0]
            .arguments
            .contains(&Argument::ScopeType("colony".into()))
    );
    assert_eq!(&body[errors[0].related[0].range.clone()], "$RUN$");
}

#[test]
fn one_error_retains_each_failing_insertion_but_only_one_missing_argument() {
    let db = Database::default();
    let body = r#"twice = { capital_scope = { $ACTION$ this = { $ACTION$ } } }
                  nested = { log = $REQUIRED$ }"#;
    let caller = country(
        r#"immediate = {
        twice = { ACTION = "set_country_flag = bad nested = {}" }
    }"#,
    );
    let p = project(&db, &[(EFFECTS, body), (EVENTS, &caller)]);
    let errors = diagnostics(&db, p);
    assert_eq!(
        locations(errors, &caller),
        [
            (Code::ScopeMismatch, "set_country_flag"),
            (Code::MissingArgument, "nested"),
        ]
    );
    let sites = errors[0]
        .related
        .iter()
        .map(|s| s.range.start)
        .collect::<Vec<_>>();
    assert_eq!(
        sites,
        [
            body.find("$ACTION$").unwrap(),
            body.rfind("$ACTION$").unwrap()
        ]
    );
}

#[test]
fn a_bare_outer_parameter_can_supply_a_required_field() {
    let db = Database::default();
    let body = r#"
        run = { $ACTION$ }
        wrapper = { run = { ACTION = "give_technology = { $FIELDS$ message = bad }" } }
    "#;
    let p = project(&db, &[(EFFECTS, body)]);
    let errors = diagnostics(&db, p);
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(errors[0].code, Code::InvalidValue);
    assert_eq!(&body[errors[0].location.range.clone()], "bad");
}

#[test]
fn a_known_scope_link_inside_an_argument_keeps_field_and_reference_errors() {
    let db = Database::default();
    let caller = country(
        r#"immediate = {
        run = { ACTION = "capital_scope = { typo = yes if = { limit = { is_capital = maybe } } }" }
    }"#,
    );
    let p = project(&db, &[(EFFECTS, "run = { $ACTION$ }"), (EVENTS, &caller)]);
    assert_eq!(
        locations(diagnostics(&db, p), &caller),
        [
            (Code::UnknownReference, "typo"),
            (Code::InvalidValue, "maybe"),
        ]
    );
}

#[test]
fn a_recursive_forwarder_retains_all_related_parameter_uses() {
    let db = Database::default();
    let body = r#"
        probe = { inner = { RUN = $ACTION$ } inner = { RUN = $ACTION$ } }
        inner = { $RUN$ probe = { ACTION = $RUN$ } }
    "#;
    let caller = country(r#"immediate = { probe = { ACTION = "set_ship_flag = bad" } }"#);
    let p = project(&db, &[(EFFECTS, body), (EVENTS, &caller)]);
    let errors = diagnostics(&db, p);
    assert_eq!(
        locations(errors, &caller),
        [(Code::ScopeMismatch, "set_ship_flag")]
    );
    let sites: Vec<_> = errors[0]
        .related
        .iter()
        .map(|site| site.range.start)
        .collect();
    assert_eq!(
        sites,
        [
            body.find("$ACTION$").unwrap(),
            body.rfind("$ACTION$").unwrap()
        ]
    );
}

#[test]
fn a_library_exports_setters_from_quoted_actions_with_reference_checks_off() {
    let mut db = Database::default();
    let body = r#"apply = { $ACTION$ }
        wrapper = { apply = { ACTION = "set_country_flag = shared" } }"#;
    let file = File::new(&db, EFFECTS.into(), body.into());
    let library = Project::new(&db, "src/mod.pdx".into(), vec![file], pdx_rules::bundled());
    let exported = facts(&db, library);
    let caller = country("trigger = { has_country_flag = shared }");
    let p = project(&db, &[(EVENTS, &caller)]);
    p.set_dependencies(&mut db)
        .to(vec![("support".into(), exported.into())]);
    assert!(diagnostics(&db, p).is_empty(), "{:?}", diagnostics(&db, p));
}

#[test]
fn a_sibling_argument_can_select_the_insertion_scope() {
    let mut db = Database::default();
    let body = r#"
        run = { $WHERE$ = { $ACTION$ } }
        wrapper = { run = { WHERE = $TARGET$ ACTION = $RUN$ } }
    "#;
    let caller = country(
        r#"immediate = {
        run = { WHERE = capital_scope ACTION = "set_country_flag = bad" }
        wrapper = { TARGET = capital_scope RUN = "set_country_flag = bad" }
        wrapper = { TARGET = this RUN = "set_country_flag = good" }
    }"#,
    );
    let local = project(&db, &[(EFFECTS, body), (EVENTS, &caller)]);
    let library = facts(&db, project(&db, &[(EFFECTS, body)]));
    let imported = project(&db, &[(EVENTS, &caller)]);
    imported.set_vanilla(&mut db).to(Some(library.into()));
    for p in [local, imported] {
        let errors = diagnostics(&db, p);
        assert_eq!(
            locations(errors, &caller),
            [
                (Code::ScopeMismatch, "set_country_flag"),
                (Code::ScopeMismatch, "set_country_flag"),
            ]
        );
        for error in errors {
            assert!(
                error
                    .arguments
                    .contains(&Argument::ScopeType("colony".into()))
            );
            assert!(caller[error.location.range.start..].starts_with("set_country_flag = bad"));
        }
    }
}

#[test]
fn selector_defaults_stay_in_the_declaring_project() {
    let db = Database::default();
    let body = "run = { $WHERE|capital_scope$ = { $ACTION$ } }";
    let caller = country(r#"immediate = { run = { ACTION = "set_country_flag = bad" } }"#);
    let p = project(&db, &[(EFFECTS, body), (EVENTS, &caller)]);
    assert_eq!(
        locations(diagnostics(&db, p), &caller),
        [(Code::ScopeMismatch, "set_country_flag")]
    );
    let exported = facts(&db, p);
    let checks = &exported.script_argument_checks["scripted_effect"]["run"]["ACTION"];
    assert!(
        !format!("{checks:?}").contains("capital_scope"),
        "{checks:?}"
    );
}

#[test]
fn an_inactive_script_use_does_not_hide_a_flag_owner() {
    let db = Database::default();
    let body = "run = { [[SCRIPT] $ARG$ ] [[!SCRIPT] set_country_flag = done@$ARG$ ] }";
    let caller = country("immediate = { run = { SCRIPT = no ARG = event_target:missing } }");
    let p = project(&db, &[START, (EFFECTS, body), (EVENTS, &caller)]);
    let errors = diagnostics(&db, p);
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(errors[0].code, Code::UnknownReference);
    assert!(
        errors[0]
            .arguments
            .contains(&Argument::Id("missing".into()))
    );
}

#[test]
fn ordinary_quoted_text_keeps_its_deferred_guard() {
    let db = Database::default();
    let body = r#"
        message = { log = $TEXT$ [[TEXT] log = $EXTRA$ ] }
        wrapper = { message = { TEXT = "version=$VERSION$" } }
    "#;
    let p = project(&db, &[(EFFECTS, body)]);
    assert!(diagnostics(&db, p).is_empty(), "{:?}", diagnostics(&db, p));
}

#[test]
fn a_dynamic_event_target_leaves_independent_value_checks_active() {
    let db = Database::default();
    let body = r#"
        apply = { $ACTION$ }
        wrapper = { apply = {
            ACTION = "event_target:$TARGET$ = { if = { limit = { is_ai = maybe } } }"
        } }
    "#;
    let p = project(&db, &[(EFFECTS, body)]);
    let errors = diagnostics(&db, p);
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(errors[0].code, Code::InvalidValue);
    assert_eq!(&body[errors[0].location.range.clone()], "maybe");
}

#[test]
fn constructed_commands_retain_all_failing_insertions() {
    let db = Database::default();
    let body = r#"
        twice = { capital_scope = { $ACTION$ this = { $ACTION$ } } }
        nested = { set_$KIND$_flag = x }
    "#;
    let caller = country(r#"immediate = { twice = { ACTION = "nested = { KIND = country }" } }"#);
    let p = project(&db, &[(EFFECTS, body), (EVENTS, &caller)]);
    let errors = diagnostics(&db, p);
    assert_eq!(
        locations(errors, &caller),
        [(Code::ScopeMismatch, "country")]
    );
    let sites: Vec<_> = errors[0]
        .related
        .iter()
        .map(|s| &body[s.range.clone()])
        .collect();
    assert_eq!(sites, ["set_$KIND$_flag", "$ACTION$", "$ACTION$"]);
}

#[test]
fn correlated_selectors_keep_every_insertion() {
    let db = Database::default();
    let body = r#"run = {
        $A$ = { $C$ = { $ACTION$ } }
        $A$ = { $D$ = { $ACTION$ } }
        $B$ = { $C$ = { $ACTION$ } }
        $B$ = { $D$ = { $ACTION$ } }
    }"#;
    let caller = country(
        r#"immediate = {
        run = { A = capital_scope B = this C = capital_scope D = this ACTION = "set_planet_flag = bad" }
    }"#,
    );
    let p = project(&db, &[(EFFECTS, body), (EVENTS, &caller)]);
    let errors = diagnostics(&db, p);
    assert_eq!(
        locations(errors, &caller),
        [(Code::ScopeMismatch, "set_planet_flag")]
    );
    assert_eq!(
        errors[0].related[0].range.start,
        body.rfind("$ACTION$").unwrap()
    );
}

#[test]
fn branching_selectors_keep_each_binding_without_expanding_every_path() {
    use std::fmt::Write;
    let db = Database::default();
    let depth = 22;
    let mut body = String::from("run_1 = { $LEFT$ = { $ACTION$ } $RIGHT$ = { $ACTION$ } }\n");
    for i in 2..=depth {
        let prior = i - 1;
        let (left, then, right) = if i % 2 == 0 {
            ("$LEFT$", "$LEFT$", "$RIGHT$")
        } else {
            ("root", "capital_scope", "this")
        };
        writeln!(
            body,
            r#"run_{i} = {{
            {left} = {{ {then} = {{ run_{prior} = {{ LEFT = $LEFT$ RIGHT = $RIGHT$ ACTION = $ACTION$ }} }} }}
            {right} = {{ run_{prior} = {{ LEFT = $LEFT$ RIGHT = $RIGHT$ ACTION = $ACTION$ }} }}
        }}"#
        )
        .unwrap();
    }
    // Only the path that selects THIS at every layer stays in country scope.
    let caller = country(&format!(
        r#"immediate = {{ run_{depth} = {{ LEFT = root.capital_scope RIGHT = this ACTION = "set_planet_flag = bad" }} }}"#
    ));
    let p = project(&db, &[(EFFECTS, &body), (EVENTS, &caller)]);
    let errors = diagnostics(&db, p);
    assert_eq!(
        locations(errors, &caller),
        [(Code::ScopeMismatch, "set_planet_flag")]
    );
    let library = facts(&db, p);
    let checks =
        &library.script_argument_checks["scripted_effect"][&format!("run_{depth}")]["ACTION"];
    assert_eq!(checks.len(), 2);
}

#[test]
fn quoted_defaults_are_checked_at_each_insertion_without_a_call() {
    let db = Database::default();
    let source = r#"
        scripted_effect run<country>(ACTION: effect<country> = "set_planet_flag = bad") { $ACTION$ }
        scripted_effect visit<country>(ACTION = "set_country_flag = bad", CONDITION: trigger<colony> = "is_ai = yes") {
            $ACTION$
            capital_scope = { if = { limit = { $CONDITION$ } $ACTION$ } }
        }
        scripted_effect good<country>(ACTION: effect<colony> = "set_planet_flag = ok") {
            capital_scope = { $ACTION$ }
        }
    "#;
    let p = project(&db, &[("src/mod.pdx", source)]);
    let errors = diagnostics(&db, p);
    let mut sites = errors
        .iter()
        .map(|d| {
            assert_eq!(d.code, Code::ScopeMismatch, "{errors:?}");
            &source[d.location.range.clone()]
        })
        .collect::<Vec<_>>();
    sites.sort();
    assert_eq!(sites, ["is_ai", "set_country_flag", "set_planet_flag"]);
}

#[test]
fn forwarded_presence_uses_the_default_only_for_omitted_arguments() {
    let db = Database::default();
    let source = r#"
        inner: scripted_effect = { [[ON] $ACTION$ ] [[!ON] $OTHER$ ] }
        scripted_effect wrapper<country>(ON: bool = yes, ACTION, OTHER) {
            inner = { ON = $ON$ ACTION = $ACTION$ OTHER = $OTHER$ }
        }
        scripted_effect off<country>(ON: bool = no, ACTION, OTHER) {
            inner = { ON = $ON$ ACTION = $ACTION$ OTHER = $OTHER$ }
        }
    "#;
    for (wrapper, on, active) in [
        ("wrapper", "", true),
        ("wrapper", "ON = no", false),
        ("wrapper", "ON = yes", true),
        ("off", "", false),
        ("off", "ON = yes", true),
    ] {
        let caller = country(&format!(
            r#"immediate = {{
            {wrapper} = {{ {on} ACTION = "set_planet_flag = bad" OTHER = "set_fleet_flag = bad" }}
        }}"#
        ));
        let p = project(&db, &[("src/mod.pdx", source), (EVENTS, &caller)]);
        let expected = if active {
            "set_planet_flag"
        } else {
            "set_fleet_flag"
        };
        assert_eq!(
            locations(diagnostics(&db, p), &caller),
            [(Code::ScopeMismatch, expected)],
            "{wrapper} {on}"
        );
    }
}

#[test]
fn quoted_defaults_check_nested_calls_once_at_the_declaration() {
    let db = Database::default();
    let source = r#"
        scripted_effect planet_only<planet>() { set_planet_flag = ok }
        scripted_effect run<country>(ACTION: effect<country> = "planet_only = yes") { $ACTION$ }
        scripted_effect caller<country>() { run = {} run = {} }
    "#;
    let p = project(&db, &[("src/mod.pdx", source)]);
    let errors = diagnostics(&db, p);
    let [error] = errors.as_slice() else {
        panic!("{errors:?}")
    };
    assert_eq!(error.code, Code::ScopeMismatch);
    assert_eq!(
        error.location.range.start,
        source.rfind("planet_only").unwrap()
    );
}

#[test]
fn a_forwarded_guard_keeps_its_omission_rule_in_library_checks() {
    let mut db = Database::default();
    let source = r#"
        inner: scripted_effect = { [[ON] $ACTION$ ] }
        scripted_effect wrapper<country>(ON: bool = yes, ACTION) {
            inner = { ON = $ON$ ACTION = $ACTION$ }
        }
    "#;
    let library = project(&db, &[("src/mod.pdx", source)]);
    let exported = facts(&db, library);
    let caller = country(
        r#"immediate = {
        wrapper = { ACTION = "set_planet_flag = bad" }
        wrapper = { ON = no ACTION = "set_fleet_flag = skipped" }
    }"#,
    );
    let p = project(&db, &[(EVENTS, &caller)]);
    p.set_vanilla(&mut db).to(Some(exported.into()));
    assert_eq!(
        locations(diagnostics(&db, p), &caller),
        [(Code::ScopeMismatch, "set_planet_flag")]
    );
}

#[test]
fn module_blocks_use_the_parameter_type_and_keep_source_ranges() {
    let db = Database::default();
    let source = r#"
        scripted_effect apply_to_planets<country>(ACTION: effect<planet>, ENERGY: float) {
            every_controlled_planet = { $ACTION$ }
            add_resource = { energy = $ENERGY$ }
        }
        scripted_effect caller<country>() {
            apply_to_planets = {
                ACTION = {
                    log = "λ"
                    set_country_flag = x
                }
                ENERGY = { amount = 2 }
            }
        }
    "#;
    let file = File::new(&db, "src/mod.pdx".into(), source.into());
    let p = Project::new(&db, "src/mod.pdx".into(), vec![file], pdx_rules::bundled());
    let errors = diagnostics(&db, p);
    let sites: Vec<_> = errors
        .iter()
        .map(|error| {
            assert_eq!(error.location.path.to_str(), Some("src/mod.pdx"));
            (error.code, &source[error.location.range.clone()])
        })
        .collect();
    assert_eq!(
        sites,
        [
            (Code::ScopeMismatch, "set_country_flag"),
            (Code::InvalidArgument, "{ amount = 2 }")
        ],
        "{errors:?}"
    );
    assert_eq!(&source[errors[0].related[0].range.clone()], "$ACTION$");
}

#[test]
fn a_module_checks_blocks_against_vanilla_insertion_sites() {
    let mut db = Database::default();
    let vanilla = facts(&db, project(&db, &[(EFFECTS, PROBE)]));
    let source = r#"scripted_effect caller<country>() {
        probe_each_planet = {
            CONDITION = { is_ai = yes }
            ACTION = { set_planet_flag = ok }
        }
    }"#;
    let p = project(&db, &[("src/mod.pdx", source)]);
    p.set_vanilla(&mut db).to(Some(vanilla.into()));
    let errors = diagnostics(&db, p);
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(errors[0].code, Code::ScopeMismatch);
    assert_eq!(&source[errors[0].location.range.clone()], "is_ai");
    assert!(
        errors[0]
            .arguments
            .contains(&Argument::Library("vanilla".into()))
    );
}

#[test]
fn inferred_blocks_are_checked_in_each_insertion_scope() {
    let db = Database::default();
    let source = r#"
        twice: scripted_effect = {
            $ACTION$
            capital_scope = { $ACTION$ }
        }
        scripted_effect caller<country>() {
            twice = { ACTION = { set_country_flag = c set_planet_flag = p } }
        }
    "#;
    let p = project(&db, &[("src/mod.pdx", source)]);
    let errors = diagnostics(&db, p);
    assert_eq!(errors.len(), 2, "{errors:?}");
    for (command, site) in [
        ("set_planet_flag", source.find("$ACTION$")),
        ("set_country_flag", source.rfind("$ACTION$")),
    ] {
        let error = errors
            .iter()
            .find(|error| &source[error.location.range.clone()] == command)
            .unwrap();
        assert_eq!(error.code, Code::ScopeMismatch);
        assert_eq!(error.related[0].range.start, site.unwrap());
    }
}

#[test]
fn block_target_saves_belong_to_the_insertion_scope() {
    let db = Database::default();
    let source = r#"
        namespace = probe
        country_event = { id = probe.1 is_triggered_only = yes hide_window = yes
            immediate = {
                probe_each_planet = { CONDITION = { is_capital = yes } ACTION = { save_event_target_as = saved } }
                event_target:saved = { set_country_flag = bad }
            }
        }
    "#;
    let p = project(&db, &[START, (EFFECTS, PROBE), ("src/mod.pdx", source)]);
    let errors = diagnostics(&db, p);
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(errors[0].code, Code::ScopeMismatch);
    assert_eq!(
        &source[errors[0].location.range.clone()],
        "set_country_flag"
    );
    assert!(
        errors[0]
            .arguments
            .contains(&Argument::ScopeType("colony".into()))
    );
}

#[test]
fn guarded_blocks_follow_the_active_parameter_use() {
    let db = Database::default();
    let source = r#"
        choose: scripted_effect = {
            [[ON] $ACTION$ ]
            [[!ON] add_resource = { energy = $ACTION$ } ]
        }
        optional: scripted_effect = { [[ACTION] $ACTION$ ] }
        scripted_effect caller<country>(USE?: bool) {
            choose = { ON = yes ACTION = { set_planet_flag = bad } }
            choose = { ON = no ACTION = { set_country_flag = wrong_type } }
            optional = { [[USE] ACTION = { set_planet_flag = also_bad } ] }
        }
    "#;
    let file = File::new(&db, "src/mod.pdx".into(), source.into());
    let p = Project::new(&db, "src/mod.pdx".into(), vec![file], pdx_rules::bundled());
    let errors = diagnostics(&db, p);
    let sites: Vec<_> = errors
        .iter()
        .map(|error| (error.code, &source[error.location.range.clone()]))
        .collect();
    assert_eq!(
        sites,
        [
            (Code::ScopeMismatch, "set_planet_flag"),
            (Code::ScopeMismatch, "set_planet_flag"),
            (Code::InvalidArgument, "{ set_country_flag = wrong_type }"),
        ],
        "{errors:?}"
    );
}

#[test]
fn a_multiline_string_cannot_be_quoted_as_single_line_script() {
    let db = Database::default();
    let source = "run: scripted_effect = { $ACTION$ }\ncaller: scripted_effect = { run = { ACTION = { log = \"one\ntwo\" } } }";
    let p = project(&db, &[("src/mod.pdx", source)]);
    let errors = diagnostics(&db, p);
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(errors[0].code, Code::InvalidValue);
    assert_eq!(&source[errors[0].location.range.clone()], "\"one\ntwo\"");
}

#[test]
fn excessive_nested_escaping_stops_before_rendering() {
    let db = Database::default();
    let nested = "run = { ACTION = { ".repeat(30) + "log = \"x\"" + &" } }".repeat(30);
    let source =
        format!("run: scripted_effect = {{ $ACTION$ }} caller: scripted_effect = {{ {nested} }}");
    let p = project(&db, &[("src/mod.pdx", &source)]);
    assert!(
        diagnostics(&db, p)
            .iter()
            .any(|d| d.code == Code::NestingLimit)
    );
    assert!(pdx_analysis::checked_mod(&db, p).is_none());
}

#[test]
fn escape_budget_counts_defaults_at_each_use_before_rendering() {
    let db = Database::default();
    // After 18 layers, 62 escaped characters fit, including the two
    // delimiters added when a bare word has a quoted default.
    for (slashes, value, exceeds) in [
        (40, r#""$LABEL$""#, false),
        (40, r#""$LABEL$ $LABEL$""#, true),
        (60, "$LABEL$", false),
        (62, "$LABEL$", true),
    ] {
        let default = "\\".repeat(slashes);
        let source = format!(
            r#"run: scripted_effect = {{ $ACTION$ }}
scripted_effect caller<country>(LABEL: string = "{default}") {{
    {}log = {value}{}
}}"#,
            "run = { ACTION = { ".repeat(18),
            " } }".repeat(18)
        );
        let p = project(&db, &[("src/mod.pdx", &source)]);
        let errors = diagnostics(&db, p);
        if exceeds {
            assert_eq!(errors.len(), 1, "{errors:?}");
            assert_eq!(errors[0].code, Code::NestingLimit);
            assert_eq!(&source[errors[0].location.range.clone()], value);
            assert!(pdx_analysis::checked_mod(&db, p).is_none());
        } else {
            assert!(errors.is_empty(), "{errors:?}");
            assert!(pdx_analysis::checked_mod(&db, p).is_some());
        }
    }
}

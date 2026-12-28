use pdx_analysis::{
    Argument::*, Code, Database, File, Project, Setter, Severity, diagnostics, facts,
    resolved_references,
};

fn project(db: &Database, source: &str) -> Project {
    let file = File::new(db, "src/mod.pdx".into(), source.into());
    Project::new(db, "src/mod.pdx".into(), vec![file], pdx_rules::bundled())
}

#[test]
fn undeclared_names_are_known_only_in_the_set_written() {
    let mut db = Database::default();
    let source = r#"
    reads: scripted_trigger = {
        has_country_flag = echo_heard
        has_planet_flag = echo_heard
        has_country_flag = "echo_herd"
        has_country_flag = rebel_empire_@prev
        has_country_flag = cleared
        has_country_flag = prefix_$NAME$
    }
    writes: scripted_effect = {
        from = { set_country_flag = echo_heard }
        set_country_flag = rebel_empire_@root
        remove_country_flag = cleared
    }"#;
    let p = project(&db, source);
    assert!(diagnostics(&db, p).is_empty());
    p.set_complete(&mut db).to(true);
    let errors = diagnostics(&db, p);
    assert_eq!(errors.len(), 4, "{errors:?}");
    for error in errors {
        assert_eq!(error.code, Code::UnknownReference);
        assert_eq!(error.severity, Severity::Warning);
        let name = &source[error.location.range.clone()];
        let mut expected = vec![Id(name.into())];
        match name {
            "echo_heard" => expected.extend([
                ExpectedKind("planet_flag".into()),
                ActualKind("country_flag".into()),
            ]),
            "echo_herd" => expected.extend([
                ExpectedKind("country_flag".into()),
                SuggestedId("echo_heard".into()),
            ]),
            "cleared" => expected.push(ExpectedKind("country_flag".into())),
            _ => panic!("{error:?}"),
        }
        assert_eq!(error.arguments, expected);
    }
    assert_eq!(resolved_references(&db, p).len(), 2);
}

#[test]
fn libraries_supply_names_without_reexporting_them() {
    let mut db = Database::default();
    let vanilla = project(
        &db,
        "a: scripted_effect = { set_country_flag = only_vanilla }",
    );
    let dependency = project(
        &db,
        "b: scripted_effect = { set_country_flag = only_dependency }",
    );
    let p = project(
        &db,
        "c: scripted_trigger = { has_country_flag = only_vanilla has_country_flag = only_dependency }",
    );
    let base = facts(&db, vanilla);
    let extra = facts(&db, dependency);
    p.set_vanilla(&mut db).to(Some(base.into()));
    assert_eq!(diagnostics(&db, p).len(), 1);
    p.set_dependencies(&mut db)
        .to(vec![("extra".into(), extra.into())]);
    assert!(diagnostics(&db, p).is_empty());
    assert!(facts(&db, p).values.is_empty());
}

#[test]
fn variables_are_checked_but_saved_targets_are_deferred() {
    let db = Database::default();
    let rules=pdx_rules::Rules::load(&[("test.cwt",r#"
    types = { type[test] = { path = game/common/test } }
    test = { writes = { { write = value_set[variable] } } reads = { value[variable] } local = value[event_target] global = value[global_event_target] }
    "#)]).unwrap();
    let file = File::new(
        &db,
        "mod.pdx".into(),
        "x: test = { reads = { known missing } writes = { { write = known } } local = a global = b }".into(),
    );
    let p = Project::builder("mod.pdx".into(), vec![file], rules.into())
        .complete(true)
        .new(&db);
    let errors = diagnostics(&db, p);
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(
        errors[0].arguments,
        [Id("missing".into()), ExpectedKind("variable".into())]
    );
}

#[test]
fn a_known_precursor_also_satisfies_a_star_flag_read() {
    let mut db = Database::default();
    let p = project(
        &db,
        "ancient: precursor = {} t: scripted_trigger = { has_star_flag = ancient has_star_flag = missing }",
    );
    p.set_complete(&mut db).to(true);
    let errors: Vec<_> = diagnostics(&db, p)
        .iter()
        .filter(|d| d.arguments.contains(&ExpectedKind("star_flag".into())))
        .collect();
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(errors[0].arguments[0], Id("missing".into()));
}

#[test]
fn keyed_and_bare_readers_try_each_set_before_reporting_the_first() {
    let db = Database::default();
    let rules = pdx_rules::Rules::load(&[(
        "test.cwt",
        r#"
        types = { type[test] = { path = game/common/test } }
        test = {
            read = value[first]
            read = value[second]
            list = { value[first] value[second] }
            write = value_set[second]
        }
    "#,
    )])
    .unwrap();
    let file = File::new(
        &db,
        "mod.pdx".into(),
        "x: test = { read = foo list = { foo missing } write = foo }".into(),
    );
    let p = Project::builder("mod.pdx".into(), vec![file], rules.into())
        .complete(true)
        .new(&db);
    let errors = diagnostics(&db, p);
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(
        errors[0].arguments,
        [Id("missing".into()), ExpectedKind("first".into())]
    );
    let sites = resolved_references(&db, p);
    assert_eq!(sites.len(), 2);
    assert!(sites.iter().all(|site| site.expected == "second"));
}

#[test]
fn a_literal_or_scope_alternative_does_not_need_a_setter() {
    let mut db = Database::default();
    let source = "e: scripted_effect = {
        exile_leader_as = known_exile
        set_leader = known_exile
        set_leader = last_created_leader
        set_leader = event_target:saved_leader
        set_leader = from.leader
        set_leader = missing_exile
    }";
    let p = project(&db, source);
    p.set_complete(&mut db).to(true);
    let names: Vec<_> = diagnostics(&db, p)
        .iter()
        .filter(|d| d.arguments.contains(&ExpectedKind("exiled_leader".into())))
        .map(|d| &source[d.location.range.clone()])
        .collect();
    assert_eq!(names, ["missing_exile"]);
}

#[test]
fn uncertain_blocks_supply_literal_setters_but_no_reads() {
    let mut db = Database::default();
    let source = "e: scripted_effect = {
        $TARGET$ = {
            set_country_flag = in_parameter_block
            if = { limit = { has_country_flag = unknown_in_block } set_country_flag = nested }
            set_country_flag = built_$NAME$
        }
        random_list = { $WEIGHT$ = { set_country_flag = weighted } }
        [[OPTIONAL] set_country_flag = in_region has_country_flag = unknown_in_region ]
        set_country_flag = suffixed@$OWNER$
    }
    t: scripted_trigger = {
        has_country_flag = in_parameter_block
        has_country_flag = nested
        has_country_flag = weighted
        has_country_flag = in_region
        has_country_flag = suffixed
        has_country_flag = built_x
        has_country_flag = unknown_name@$OWNER$
    }";
    let p = project(&db, source);
    p.set_complete(&mut db).to(true);
    let names: Vec<_> = diagnostics(&db, p)
        .iter()
        .filter(|d| d.arguments.contains(&ExpectedKind("country_flag".into())))
        .map(|d| &source[d.location.range.clone()])
        .collect();
    assert_eq!(names, ["built_x", "unknown_name"]);
}

#[test]
fn unset_flags_and_variables_give_at_most_a_warning() {
    let db = Database::default();
    let rules = pdx_rules::Rules::load(&[(
        "test.cwt",
        "types = { type[test] = { path = game/common/test } }
        test = {
            flag = value[country_flag]
            variable = value[variable]
            ## severity = error
            strict = value[planet_flag]
            ## severity = info
            quiet = value[fleet_flag]
            ## severity = info
            place = value[point_of_interest]
            definition = <test>
        }",
    )])
    .unwrap();
    let source =
        "x: test = { flag = a variable = b strict = c quiet = d place = e definition = f }";
    let file = File::new(&db, "mod.pdx".into(), source.into());
    let p = Project::builder("mod.pdx".into(), vec![file], rules.into())
        .complete(true)
        .new(&db);
    let mut found: Vec<_> = diagnostics(&db, p)
        .iter()
        .map(|d| {
            assert_eq!(d.code, Code::UnknownReference);
            (&source[d.location.range.clone()], d.severity)
        })
        .collect();
    found.sort_by_key(|(name, _)| *name);
    assert_eq!(
        found,
        [
            ("a", Severity::Warning),
            ("b", Severity::Warning),
            ("c", Severity::Warning),
            ("d", Severity::Info),
            ("e", Severity::Error),
            ("f", Severity::Error),
        ]
    );
    assert!(pdx_analysis::checked_mod(&db, p).is_none());
}

#[test]
fn an_unset_flag_does_not_block_output() {
    let mut db = Database::default();
    let p = project(&db, "t: scripted_trigger = { has_country_flag = never }");
    p.set_complete(&mut db).to(true);
    assert_eq!(diagnostics(&db, p).len(), 1);
    assert!(pdx_analysis::checked_mod(&db, p).is_some());
}

#[test]
fn rules_can_predefine_names_and_name_patterns() {
    let db = Database::default();
    let rules = pdx_rules::Rules::load(&[(
        "test.cwt",
        r#"
        types = { type[test] = { path = game/common/test } type[metal] = { path = game/common/metal } }
        values = {
            value[variable] = { local_tier local_spent_<metal> }
            value[country_flag] = { released }
        }
        test = { variables = { value[variable] } country = value[country_flag] planet = value[planet_flag] }
    "#,
    )])
    .unwrap();
    let source = "iron: metal = {} x: test = {
        variables = { local_tier local_spent_iron local_spent_iorn local_spent_ released }
        country = released
        planet = released
    }";
    let file = File::new(&db, "mod.pdx".into(), source.into());
    let p = Project::builder("mod.pdx".into(), vec![file], rules.into())
        .complete(true)
        .new(&db);
    let errors: Vec<_> = diagnostics(&db, p)
        .iter()
        .map(|d| d.arguments.as_slice())
        .collect();
    let id = |name: &str| Id(name.into());
    let expected = |name: &str| ExpectedKind(name.into());
    assert_eq!(
        errors,
        [
            &[
                id("local_spent_iorn"),
                expected("variable"),
                SuggestedId("local_spent_iron".into())
            ][..],
            &[id("local_spent_"), expected("variable")],
            &[
                id("released"),
                expected("variable"),
                ActualKind("country_flag".into())
            ],
            &[
                id("released"),
                expected("planet_flag"),
                ActualKind("country_flag".into())
            ],
        ]
    );
    assert!(facts(&db, p).values.is_empty());
    assert_eq!(resolved_references(&db, p).len(), 3);
}

#[test]
fn a_setter_writes_every_set_of_its_field() {
    let db = Database::default();
    let rules = pdx_rules::Rules::load(&[(
        "test.cwt",
        r#"
        types = { type[test] = { path = game/common/test } }
        test = {
            save = value_set[first]
            save = value_set[second]
            read = { value[first] = value[second] }
            other = value[third]
        }
    "#,
    )])
    .unwrap();
    let source = "x: test = { save = foo read = { foo = foo } other = foo }";
    let file = File::new(&db, "mod.pdx".into(), source.into());
    let p = Project::builder("mod.pdx".into(), vec![file], rules.into())
        .complete(true)
        .new(&db);
    let errors = diagnostics(&db, p);
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(errors[0].arguments[1], ExpectedKind("third".into()));
}

#[test]
fn a_number_can_replace_the_scope_of_a_dynamic_flag() {
    let mut db = Database::default();
    let source = "e: scripted_effect = {
        set_country_flag = host_@this
        set_country_flag = plain
        set_variable = { which = count_@this value = 1 }
    }
    t: scripted_trigger = {
        has_country_flag = host_0
        has_country_flag = host_12
        has_country_flag = host_x
        has_country_flag = host_
        has_country_flag = host0
        has_country_flag = plain1
        has_planet_flag = host_0
        is_variable_set = count_0
    }";
    let p = project(&db, source);
    p.set_complete(&mut db).to(true);
    let names: Vec<_> = diagnostics(&db, p)
        .iter()
        .map(|d| &source[d.location.range.clone()])
        .collect();
    assert_eq!(names, ["host_x", "host0", "plain1", "host_0", "count_0"]);
}

#[test]
fn a_mod_can_read_game_names_with_its_own_and_vanilla_definitions() {
    let mut db = Database::default();
    let vanilla = facts(&db, project(&db, "energy: resource = {}"));
    let source = "local: resource = {} t: scripted_trigger = {
        is_variable_set = local_spent_energy
        is_variable_set = local_spent_local
        is_variable_set = local_spent_enrgy
    }";
    let p = project(&db, source);
    p.set_vanilla(&mut db).to(Some(vanilla.into()));
    let names: Vec<_> = diagnostics(&db, p)
        .iter()
        .filter(|d| d.arguments.contains(&ExpectedKind("variable".into())))
        .map(|d| &source[d.location.range.clone()])
        .collect();
    assert_eq!(names, ["local_spent_enrgy"]);
}

#[test]
fn connected_scripts_check_local_saves_but_defer_a_conflicting_global() {
    let mut db = Database::default();
    let source = r#"
    on_game_start_country: on_action = { events = { probe.1 } }
    country_event: event = { id = probe.1 hide_window = yes is_triggered_only = yes
        immediate = { writes = yes if = { limit = { reads = { TARGET = probe_capital } } } }
    }
    writes: scripted_effect = {
        capital_scope = { save_event_target_as = probe_capital save_global_event_target_as = both save_event_target_as = uncertain }
        root = { save_event_target_as = both }
        from = { save_event_target_as = uncertain }
    }
    reads: scripted_trigger = {
        event_target:probe_capital = { is_capital = yes }
        event_target:probe_capitol = { is_capital = yes }
        event_target:probe_capital = { is_ai = no }
        event_target:both = { is_ai = no }
        event_target:uncertain = { is_ai = no }
        exists = event_target:$TARGET$
    }"#;
    let p = project(&db, source);
    p.set_complete(&mut db).to(true);
    let errors = diagnostics(&db, p);
    assert_eq!(errors.len(), 2, "{errors:?}");
    assert_eq!(errors[0].code, Code::ScopeMismatch);
    assert_eq!(&source[errors[0].location.range.clone()], "is_ai");
    assert_eq!(errors[1].code, Code::UnknownReference);
    assert_eq!(&source[errors[1].location.range.clone()], "probe_capitol");
    assert_eq!(
        errors[1].arguments,
        [
            Id("probe_capitol".into()),
            ExpectedKind("event_target".into()),
            SuggestedId("probe_capital".into())
        ]
    );
}

#[test]
fn vanilla_global_target_supplies_name_and_scope() {
    let mut db = Database::default();
    let base = project(
        &db,
        "a: scripted_effect = { capital_scope = { save_global_event_target_as = Capital } }",
    );
    let vanilla = facts(&db, base);
    assert!(vanilla.event_targets["Capital"][0].global);
    let p = project(
        &db,
        "b: scripted_trigger = { exists = event_target:Capital.owner event_target:Capital = { is_ai = no } }",
    );
    p.set_vanilla(&mut db).to(Some(vanilla.into()));
    assert_eq!(pdx_analysis::vanilla_target_uses(&db, p), 2);
    let errors = diagnostics(&db, p);
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(errors[0].code, Code::ScopeMismatch);
}

#[test]
fn dependency_saves_contribute_to_scope_agreement_and_vanilla_counts() {
    let mut db = Database::default();
    let base = project(
        &db,
        "v: scripted_effect = { capital_scope = { save_event_target_as = both } }",
    );
    let dep = project(
        &db,
        "d: scripted_effect = { owner = { save_global_event_target_as = both } }",
    );
    let p = project(
        &db,
        "r: scripted_trigger = { event_target:both = { is_ai = no } }
        country_event: event = { id = probe.1 hide_window = yes is_triggered_only = yes
            immediate = { v = yes if = { limit = { r = yes } } }
        }",
    );
    let vanilla = facts(&db, base);
    let dependency = facts(&db, dep);
    p.set_vanilla(&mut db).to(Some(vanilla.into()));
    assert_eq!(pdx_analysis::vanilla_target_uses(&db, p), 1);
    assert_eq!(diagnostics(&db, p)[0].code, Code::ScopeMismatch);
    p.set_dependencies(&mut db)
        .to(vec![("extra".into(), dependency.into())]);
    assert_eq!(pdx_analysis::vanilla_target_uses(&db, p), 0);
    assert!(diagnostics(&db, p).is_empty());
    assert!(facts(&db, p).event_targets.is_empty());
}

#[test]
fn script_value_arguments_are_reads_but_log_text_is_not() {
    let mut db = Database::default();
    let source = r#"on_game_start_country: on_action = { events = { probe.1 } }
    country_event: event = { id = probe.1 hide_window = yes is_triggered_only = yes immediate = { a = yes } }
    a: scripted_effect = {
        log = "event_target:missing"
        save_event_target_as = tested
        random = { chance = value:roll|SCOPE|event_target:tested| }
    }"#;
    let p = project(&db, source);
    p.set_complete(&mut db).to(true);
    assert!(
        !diagnostics(&db, p)
            .iter()
            .any(|d| d.arguments.contains(&ExpectedKind("event_target".into())))
    );
    assert!(
        resolved_references(&db, p)
            .iter()
            .any(|r| r.expected == "event_target" && r.id == "tested")
    );
}

#[test]
fn only_scope_fields_dereference_target_spellings() {
    let db = Database::default();
    let rules = pdx_rules::Rules::load(&[(
        "test.cwt",
        "types = { type[test] = { path = game/common/test } } test = { label = scalar target = scope[any] }",
    )])
    .unwrap();
    let source = r#"x: test = { label = "event_target:missing" target = "event_target:missing" }"#;
    let file = File::new(&db, "mod.pdx".into(), source.into());
    let p = Project::builder("mod.pdx".into(), vec![file], rules.into())
        .complete(true)
        .new(&db);
    let errors = diagnostics(&db, p);
    // This definition has no known caller. Only the scope operand is a read.
    assert!(errors.is_empty(), "{errors:?}");
    assert_eq!(
        pdx_analysis::event_target_coverage(&db, p),
        pdx_analysis::EventTargetCoverage {
            uncertain: 1,
            ..Default::default()
        }
    );
}

#[test]
fn scripted_arguments_use_the_parameter_type_for_target_reads() {
    let mut db = Database::default();
    let source = r#"
        on_game_start_country: on_action = { events = { probe.1 } }
        country_event: event = { id = probe.1 hide_window = yes is_triggered_only = yes
            immediate = { capital_scope = { use_it = yes } }
        }
        show: scripted_effect = { log = "$LABEL$" set_owner = $OWNER$ }
        use_it: scripted_effect = { show = { LABEL = "event_target:label" OWNER = event_target:missing } }
    "#;
    let p = project(&db, source);
    p.set_complete(&mut db).to(true);
    let errors = diagnostics(&db, p);
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(errors[0].arguments[0], Id("missing".into()));
}

#[test]
fn literal_arguments_are_not_mutation_sites_or_vanilla_reads() {
    let mut db = Database::default();
    let base = project(
        &db,
        r#"
        save: scripted_effect = { save_event_target_as = known }
        show: scripted_effect = { log = "$LABEL$" while = { count = $COUNT$ } }
    "#,
    );
    let vanilla = facts(&db, base);
    let source = r#"on_game_start_country: on_action = { events = { probe.1 } }
    country_event: event = { id = probe.1 hide_window = yes is_triggered_only = yes immediate = { save = yes run = yes } }
    run: scripted_effect = {
        show = { LABEL = "event_target:known" COUNT = event_target:known.amount }
    }"#;
    let p = project(&db, source);
    p.set_vanilla(&mut db).to(Some(vanilla.into()));
    let sites: Vec<_> = resolved_references(&db, p)
        .into_iter()
        .filter(|site| site.expected == "event_target")
        .collect();
    assert_eq!(sites.len(), 1, "{sites:?}");
    assert_eq!(
        sites[0].origin.source.range.start,
        source.rfind("known").unwrap()
    );
    assert_eq!(pdx_analysis::vanilla_target_uses(&db, p), 1);
}

#[test]
fn declarations_cover_plain_readers_and_constrain_even_known_setters() {
    let mut db = Database::default();
    let declarations = "country_flag = echo_heard\nglobal_flag = echo_heard\nship_flag = unused";
    let reader = "listen = { has_country_flag = echo_heard has_global_flag = echo_heard has_planet_flag = echo_heard }";
    let setter = "mark = { set_planet_flag = echo_heard }";
    let files = [
        ("common/scripted_triggers/listen.txt", reader),
        ("common/scripted_effects/mark.txt", setter),
        ("src/mod.pdx", "module = flags"),
        ("src/flags.pdx", declarations),
    ]
    .map(|(path, source)| File::new(&db, path.into(), source.into()));
    let p = Project::builder("src/mod.pdx".into(), files.to_vec(), pdx_rules::bundled())
        .complete(true)
        .new(&db);
    let exported = facts(&db, p).values;
    assert!(exported["country_flag"].contains("echo_heard"));
    assert!(
        !exported
            .get("planet_flag")
            .is_some_and(|ids| ids.contains("echo_heard"))
    );
    let errors = diagnostics(&db, p);
    assert_eq!(errors.len(), 2, "{errors:?}");
    for (file, source) in [(files[0], reader), (files[1], setter)] {
        let error = errors
            .iter()
            .find(|d| &d.location.path == file.path(&db))
            .unwrap();
        assert_eq!(error.code, Code::FlagKindMismatch);
        assert_eq!(error.severity, Severity::Error);
        assert_eq!(
            error.location.range.start,
            source.rfind("echo_heard").unwrap()
        );
        assert_eq!(&source[error.location.range.clone()], "echo_heard");
        assert_eq!(
            error.arguments,
            [
                Id("echo_heard".into()),
                ExpectedKind("planet_flag".into()),
                ActualKind("country_flag".into()),
                ActualKind("global_flag".into())
            ]
        );
        assert_eq!(error.related.len(), 2);
        for (site, (start, _)) in error
            .related
            .iter()
            .zip(declarations.match_indices("echo_heard"))
        {
            assert_eq!(&site.path, files[3].path(&db));
            assert_eq!(site.range, start..start + "echo_heard".len());
        }
        assert!(pdx_analysis::message(error).contains("country_flag, global_flag"));
    }
    files[3]
        .set_text(&mut db)
        .to(format!("{declarations}\nplanet_flag = echo_heard").into());
    assert!(diagnostics(&db, p).is_empty());
    files[3].set_text(&mut db).to("".into());
    let errors = diagnostics(&db, p);
    assert_eq!(errors.len(), 2);
    assert!(
        errors
            .iter()
            .all(|d| d.code == Code::UnknownReference && d.severity == Severity::Warning)
    );
}

#[test]
fn declarations_require_a_flag_set_in_the_active_rules_and_a_module() {
    let db = Database::default();
    let rules = pdx_rules::Rules::load(&[(
        "test.cwt",
        r#"
        types = { type[test] = { path = game/common/test } }
        test = { read = value[custom_flag] set = value_set[only_set_flag] var = value_set[variable] }
        "#,
    )])
    .unwrap();
    let files = [
        (
            "mod.pdx",
            "custom_flag = a only_set_flag = b variable = c unknown_flag = d",
        ),
        ("common/test/plain.txt", "custom_flag = plain"),
    ]
    .map(|(path, text)| File::new(&db, path.into(), text.into()));
    let p = Project::builder("mod.pdx".into(), files.to_vec(), rules.into())
        .complete(true)
        .new(&db);
    let values = pdx_analysis::value_sets(&db, p);
    assert_eq!(values.len(), 2);
    assert_eq!(values["custom_flag"], ["a".into()].into());
    assert_eq!(values["only_set_flag"], ["b".into()].into());
    let errors: Vec<_> = diagnostics(&db, p)
        .iter()
        .filter(|d| &d.location.path == files[0].path(&db))
        .collect();
    assert_eq!(errors.len(), 2, "{errors:?}");
    assert!(errors.iter().all(|d| d.code == Code::MissingRegistryMarker));
}

#[test]
fn only_direct_declarations_in_reachable_modules_count() {
    let db = Database::default();
    let files = [
        (
            "src/mod.pdx",
            "inline_script = local inline_script = imported inline_script = part split country_flag = direct",
        ),
        ("src/draft.pdx", "country_flag = draft"),
        ("common/inline_scripts/local.txt", "country_flag = local"),
        ("common/inline_scripts/part.txt", "country_flag ="),
    ]
    .map(|(path, source)| File::new(&db, path.into(), source.into()));
    let p = Project::builder("src/mod.pdx".into(), files.to_vec(), pdx_rules::bundled())
        .external_scripts([("imported".into(), "country_flag = imported".into())].into())
        .new(&db);
    assert_eq!(
        pdx_analysis::value_sets(&db, p)["country_flag"],
        ["direct".into()].into()
    );
}

#[test]
fn a_declared_flag_in_a_multi_kind_field_uses_the_current_scope() {
    let db = Database::default();
    let source = r#"country_flag = seen
        country_event = {
            id = echo.1 is_triggered_only = yes hide_window = yes
            trigger = {
                timed_flag_days_left = { flag = seen value > 0 }
                capital_scope = { timed_flag_days_left = { flag = seen value > 0 } }
            }
            immediate = {
                set_saved_date = { key = seen }
                capital_scope = { set_saved_date = { key = seen } }
            }
        }"#;
    let p = project(&db, source);
    let errors = diagnostics(&db, p);
    assert_eq!(errors.len(), 2, "{errors:?}");
    for error in errors {
        assert_eq!(error.code, Code::FlagKindMismatch);
        assert_eq!(error.arguments[1], ExpectedKind("planet_flag".into()));
    }
}

#[test]
fn optional_reads_and_dynamic_families_respect_declarations() {
    let mut db = Database::default();
    let source = r#"country_flag = host_
        country_flag = owned@this
        listen: scripted_trigger = {
            [[ENABLE] has_planet_flag = owned has_planet_flag = absent ]
            has_country_flag = owned@prev
            has_country_flag = host_0
            has_planet_flag = host_0
        }"#;
    let p = project(&db, source);
    p.set_complete(&mut db).to(true);
    let errors = diagnostics(&db, p);
    assert_eq!(errors.len(), 2, "{errors:?}");
    assert!(
        errors
            .iter()
            .all(|error| error.code == Code::FlagKindMismatch)
    );
    assert_eq!(errors[0].arguments[0], Id("owned".into()));
    assert_eq!(errors[1].arguments[0], Id("host_0".into()));
}

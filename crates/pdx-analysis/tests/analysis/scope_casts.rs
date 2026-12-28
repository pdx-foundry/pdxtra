use pdx_analysis::{Code, Database, Diagnostic, File, Project, Severity, diagnostics, message};

fn check(source: &str) -> Vec<Diagnostic> {
    let db = Database::default();
    let file = File::new(&db, "src/mod.pdx".into(), source.into());
    let project = Project::new(&db, "src/mod.pdx".into(), vec![file], pdx_rules::bundled());
    diagnostics(&db, project).clone()
}

#[test]
fn mismatch_names_the_cast_that_supplied_this() {
    let source = "scripted_trigger check_probe() {
        from as country = { is_nomadic = no is_capital = yes }
    }";
    let errors = check(source);
    assert_eq!(errors.len(), 1, "{errors:?}");
    let error = &errors[0];
    assert_eq!(error.code, Code::ScopeMismatch);
    assert_eq!(&source[error.location.range.clone()], "is_capital");
    assert!(message(error).contains("cast"), "{}", message(error));
}

#[test]
fn a_cast_does_not_change_from_or_the_enclosing_scope() {
    let source = "scripted_trigger check_probe<country, from: planet>() {
        from as country = { is_nomadic = no from = { is_capital = yes } }
        from = { is_capital = yes }
        is_nomadic = no
    }";
    assert_eq!(check(source), []);
}

#[test]
fn unknown_target_is_checked_as_a_planet() {
    let source = "country_event = { id = probe.1 is_triggered_only = yes hide_window = yes
        trigger = { event_target:probe as planet = { is_capital = yes is_nomadic = no } }
    }";
    let errors = check(source);
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(errors[0].code, Code::ScopeMismatch);
    assert_eq!(&source[errors[0].location.range.clone()], "is_nomadic");
}

#[test]
fn scalar_values_cannot_have_a_scope_cast() {
    let errors = check("scripted_trigger check_probe() { cost as country = 5 }");
    assert!(
        errors.iter().any(|d| d.severity == Severity::Error),
        "{errors:?}"
    );
}

#[test]
fn unknown_type_points_to_the_name() {
    let source = "scripted_trigger check_probe() { from as planett = {} }";
    let errors = check(source);
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(errors[0].severity, Severity::Error);
    assert_eq!(&source[errors[0].location.range.clone()], "planett");
}

#[test]
fn redundant_cast_warns_only_for_an_exact_match() {
    let source = "scripted_trigger check_probe<planet, from: country | planet>() {
        from as country = { is_nomadic = no }
        owner as country = { is_nomadic = yes }
    }";
    let errors = check(source);
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(errors[0].severity, Severity::Warning);
    assert_eq!(errors[0].code, Code::RedundantScopeCast);
    assert_eq!(
        errors[0].location.range.start,
        source.rfind("country").unwrap()
    );
}

#[test]
fn a_cast_changes_the_link_output_and_preserves_prev_and_the_rule() {
    let source = "scripted_trigger check_probe<planet>() {
        owner as planet = { is_capital = yes prev = { is_capital = no } }
        owner = { is_nomadic = yes }
    }";
    assert_eq!(check(source), []);
}

#[test]
fn calls_and_nested_links_keep_the_source_of_the_rejected_scope() {
    let source = "scripted_trigger planet_test<planet>() { is_capital = yes }
    scripted_trigger check_probe() {
        from as country = {
            planet_test = yes
            this = { is_capital = yes }
        }
    }";
    let errors = check(source);
    assert_eq!(errors.len(), 2, "{errors:?}");
    for error in errors {
        assert_eq!(error.code, Code::ScopeMismatch);
        assert!(
            message(&error).contains("country from a scope cast"),
            "{error:?}"
        );
    }
}

#[test]
fn a_scope_parameter_keeps_its_declared_type_after_a_cast() {
    let source = "scripted_trigger check_probe(PLACE: scope<planet>) {
        $PLACE$ as country = { is_nomadic = yes is_capital = yes }
        $PLACE$ = { is_capital = yes }
    }";
    let errors = check(source);
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(errors[0].code, Code::ScopeMismatch);
    assert_eq!(&source[errors[0].location.range.clone()], "is_capital");
}

#[test]
fn plain_inline_script_cannot_assert_a_scope_in_a_module() {
    let db = Database::default();
    let files = [
        (
            "src/mod.pdx",
            "scripted_trigger check_probe() { inline_script = probe }",
        ),
        (
            "common/inline_scripts/probe.txt",
            "from as country = { is_capital = yes }",
        ),
    ]
    .map(|(path, text)| File::new(&db, path.into(), text.into()));
    let project = Project::new(
        &db,
        "src/mod.pdx".into(),
        files.into(),
        pdx_rules::bundled(),
    );
    assert_eq!(diagnostics(&db, project), &[]);
}

#[test]
fn a_cast_cannot_annotate_a_tagged_value_or_an_event_command() {
    for source in [
        "scripted_trigger probe() { cost as country = hsv { 0 1 0 } }",
        "country_event = { id = probe.1 is_triggered_only = yes hide_window = yes }
         scripted_effect run_event(CMD: string) { $CMD$ as country = { id = probe.1 } }",
    ] {
        let errors = check(source);
        assert!(
            errors.iter().any(|e| e.code == Code::InvalidScopeCast),
            "{errors:?}"
        );
    }
}

#[test]
fn a_save_into_a_declared_target_names_the_cast() {
    let source = "event_target = { name = site scope = planet }
        country_event = { id = probe.1 hide_window = yes is_triggered_only = yes
            immediate = { from as country = { save_event_target_as = site } }
        }";
    let errors = check(source);
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(errors[0].code, Code::EventTargetScopeMismatch);
    assert!(message(&errors[0]).contains("country from a scope cast"));
}

#[test]
fn aliases_of_the_same_scope_are_redundant() {
    let errors = check("scripted_trigger probe<planet>() { solar_system as system = {} }");
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(errors[0].code, Code::RedundantScopeCast);
}

#[test]
fn literal_data_and_boolean_parameters_are_not_scope_links() {
    for source in [
        "probe: star_class = { class = star arkship_picture = example
            planet as country = { key = pc_barren }
        }",
        "scripted_effect probe(TARGET: bool) {
            $TARGET$ as country = { set_country_flag = seen }
        }",
    ] {
        let errors = check(source);
        assert_eq!(errors.len(), 1, "{source}: {errors:?}");
        assert_eq!(errors[0].code, Code::InvalidScopeCast);
    }
}

#[test]
fn guards_check_casts_only_when_their_braces_balance() {
    let balanced = "scripted_trigger probe(ON?: bool) {
        [[ON] from as country = { is_capital = yes } ]
    }";
    let errors = check(balanced);
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(errors[0].code, Code::ScopeMismatch);

    let raw = "scripted_effect probe(ON?: bool) {
        [[ON] from as planet = { set_planet_flag = seen } if = { limit = { always = yes } ]
        [[ON] } ]
    }";
    let errors = check(raw);
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(errors[0].code, Code::InvalidScopeCast);
    assert_eq!(check(&raw.replace("from as planet =", "from =")), []);
}

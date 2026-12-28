use pdx_analysis::{
    Argument, Code, Database, Facts, File, ParameterType, Project, Required, ScriptParameter,
    ScriptSignature, ScriptVerificationCoverage, Setter, Severity, diagnostics, facts,
    scope::{ScopeSlot, ScopeType},
    script_signatures, script_verification_coverage,
};

const TRIGGERS: &str = "common/scripted_triggers/probe.txt";
const EFFECTS: &str = "common/scripted_effects/probe.txt";
const EVENTS: &str = "events/probe.txt";
const GRANT: &str = "probe_grant_tech = { give_technology = { tech = $TECH$ message = no } }";

fn project(db: &Database, files: &[(&str, &str)]) -> Project {
    let files = files
        .iter()
        .map(|(path, text)| File::new(db, (*path).into(), (*text).into()))
        .collect();
    Project::new(db, "src/mod.pdx".into(), files, pdx_rules::bundled())
}

fn country_event(body: &str) -> String {
    format!("country_event = {{ id = test.1 is_triggered_only = yes hide_window = yes {body} }}")
}

#[test]
fn calls_check_the_key_and_each_argument_at_its_own_location() {
    let mut db = Database::default();
    let game = project(
        &db,
        &[
            (
                "common/technology/test.txt",
                "tech_space_science_1 = {} tech_x = {} tech_y = {}",
            ),
            ("common/buildings/test.txt", "building_capital = {}"),
        ],
    );
    let game = facts(&db, game);
    let calls = country_event(
        r#"
        trigger = { check_empire = yes check_empire = no }
        immediate = {
            probe_grant_tech = { TECH = tech_space_science_1 }
            probe_grant_tech = {}
            probe_grant_tech = { TECH = tech_x TEHC = tech_y }
            probe_grant_tech = { TECH = building_capital }
            capital_scope = { probe_grant_tech = { TECH = tech_x } }
            probe_grant_tech = yes
            probe_grant_tech = { TECH = tech_x TECH = tech_y }
        }
    "#,
    );
    let p = project(
        &db,
        &[
            (TRIGGERS, "check_empire = { is_ai = no }"),
            (EFFECTS, GRANT),
            (EVENTS, &calls),
        ],
    );
    p.set_vanilla(&mut db).to(Some(game.into()));
    let errors = diagnostics(&db, p);
    let actual: Vec<_> = errors
        .iter()
        .map(|d| {
            assert_eq!(d.severity, Severity::Error);
            assert_eq!(d.location.path.to_str().unwrap(), EVENTS);
            (d.code, &calls[d.location.range.clone()])
        })
        .collect();
    assert_eq!(
        actual,
        [
            (Code::MissingArgument, "probe_grant_tech"),
            (Code::UnknownArgument, "TEHC"),
            (Code::InvalidArgument, "building_capital"),
            (Code::ScopeMismatch, "probe_grant_tech"),
            (Code::MissingArgument, "probe_grant_tech"),
            (Code::DuplicateArgument, "TECH"),
        ]
    );
    assert!(
        errors[0]
            .arguments
            .contains(&Argument::FieldName("TECH".into()))
    );
    assert!(
        errors[1]
            .arguments
            .contains(&Argument::SuggestedId("TECH".into()))
    );
    assert!(
        errors[2]
            .arguments
            .contains(&Argument::ExpectedKind("technology".into()))
    );
    assert_eq!(
        errors[3].arguments,
        [
            Argument::FieldName("probe_grant_tech".into()),
            Argument::ScopeSlot("THIS".into()),
            Argument::ExpectedForm("country".into()),
            Argument::ScopeType("colony".into()),
        ]
    );
    let use_site = &errors[3].related[0];
    assert_eq!(use_site.path.to_str().unwrap(), EFFECTS);
    assert_eq!(&GRANT[use_site.range.clone()], "give_technology");
    assert_eq!(
        errors[5].related[0].range.start,
        calls.rfind("TECH = tech_x").unwrap()
    );
    let coverage = script_verification_coverage(&db, p);
    assert_eq!(
        coverage["scripted_trigger"],
        ScriptVerificationCoverage {
            definitions: 1,
            called: 1,
            contradictions: 0
        }
    );
    assert_eq!(
        coverage["scripted_effect"],
        ScriptVerificationCoverage {
            definitions: 1,
            called: 1,
            contradictions: 1
        }
    );
}

#[test]
fn unknown_this_leaves_other_slots_and_arguments_checkable() {
    let db = Database::default();
    let effects = r#"
        check_slots = {
            set_country_flag = x
            root = { set_ship_flag = x }
            prev = { set_fleet_flag = x }
            add_resource = { energy = $AMOUNT$ }
        }
    "#;
    let caller = country_event("immediate = { from = { check_slots = { AMOUNT = wrong } } }");
    let p = project(&db, &[(EFFECTS, effects), (EVENTS, &caller)]);
    let errors = diagnostics(&db, p);
    assert_eq!(errors.len(), 3, "{errors:?}");
    for (d, (slot, command)) in errors
        .iter()
        .zip([("ROOT", "set_ship_flag"), ("PREV", "set_fleet_flag")])
    {
        assert_eq!(d.code, Code::ScopeMismatch);
        assert!(d.arguments.contains(&Argument::ScopeSlot(slot.into())));
        assert_eq!(&effects[d.related[0].range.clone()], command);
    }
    assert_eq!(errors[2].code, Code::InvalidArgument);
    assert_eq!(
        script_verification_coverage(&db, p)["scripted_effect"],
        ScriptVerificationCoverage {
            definitions: 1,
            called: 0,
            contradictions: 1
        }
    );
}

#[test]
fn optional_regions_defaults_and_deferred_arguments_are_independent() {
    let db = Database::default();
    let scripts = r#"
        probe = {
            [[LIMIT] is_ai = $LIMIT$ ]
            [[ENABLE] [[!SKIP] is_ai = $GUARDED$ ] ]
            is_ai = $DEFAULT|yes$
            [[OPTION] $OTHER$ ]
        }
        wrapper = {
            probe = yes
            probe = no
            probe = { ENABLE = yes SKIP = yes }
            probe = { ENABLE = yes GUARDED = $FORWARD$ }
            probe = { ENABLE = yes }
            probe = { DEFAULT = broken LIMIT = $LIMIT$ }
            probe = { OTHER = { arbitrary_script = yes } }
        }
    "#;
    let p = project(&db, &[(TRIGGERS, scripts)]);
    let errors = diagnostics(&db, p);
    assert_eq!(errors.len(), 2, "{errors:?}");
    assert_eq!(errors[0].code, Code::MissingArgument);
    assert!(
        errors[0]
            .arguments
            .contains(&Argument::FieldName("GUARDED".into()))
    );
    assert_eq!(errors[1].code, Code::InvalidArgument);
    assert_eq!(&scripts[errors[1].location.range.clone()], "broken");
}

#[test]
fn a_deferred_inline_value_is_not_an_outer_parameter() {
    let db = Database::default();
    let p = project(
        &db,
        &[
            (
                EFFECTS,
                r#"
        outer = { inline_script = { script = inner N = @factor OTHER = $OUTER$ } }
        wrapper = { outer = { OUTER = name } }
        "#,
            ),
            (
                "common/inline_scripts/inner.txt",
                "set_country_flag = prefix_$OTHER$_$N$",
            ),
        ],
    );
    let params = &script_signatures(&db, p)["scripted_effect"]["outer"].parameters;
    assert_eq!(params.keys().collect::<Vec<_>>(), ["OUTER"]);
    assert!(diagnostics(&db, p).is_empty());
}

#[test]
fn unknown_scope_and_argument_types_in_facts_do_not_hide_known_errors() {
    let mut db = Database::default();
    let mut vanilla = Facts::default();
    let signature = ScriptSignature {
        scopes: [
            (ScopeSlot::This, ScopeType::Unknown),
            (ScopeSlot::Root, ScopeType::single("ship")),
        ]
        .into(),
        parameters: [
            (
                "UNKNOWN".into(),
                ScriptParameter {
                    ty: ParameterType::Unknown,
                    required: Required::Always,
                },
            ),
            (
                "SPRITE".into(),
                ScriptParameter {
                    ty: ParameterType::Id("sprite".into()),
                    required: Required::Never,
                },
            ),
            (
                "BOOL".into(),
                ScriptParameter {
                    ty: ParameterType::Bool,
                    required: Required::Always,
                },
            ),
        ]
        .into(),
    };
    vanilla
        .script_signatures
        .entry("scripted_effect".into())
        .or_default()
        .insert("from_facts".into(), signature);
    let caller = country_event(
        "immediate = { from_facts = { UNKNOWN = {} SPRITE = GFX_probe BOOL = wrong } }",
    );
    let p = project(&db, &[(EVENTS, &caller)]);
    p.set_vanilla(&mut db).to(Some(vanilla.into()));
    let errors = diagnostics(&db, p);
    assert_eq!(errors.len(), 3, "{errors:?}");
    assert_eq!(errors[0].code, Code::ScopeMismatch);
    assert!(
        errors[0]
            .arguments
            .contains(&Argument::ScopeSlot("ROOT".into()))
    );
    assert_eq!(errors[1].code, Code::UnknownReference);
    assert_eq!(&caller[errors[1].location.range.clone()], "GFX_probe");
    assert_eq!(errors[2].code, Code::InvalidArgument);
    assert_eq!(&caller[errors[2].location.range.clone()], "wrong");
    assert!(errors.iter().all(
        |d| d.related.is_empty() && d.arguments.contains(&Argument::Library("vanilla".into()))
    ));
    assert_eq!(
        script_verification_coverage(&db, p)["scripted_effect"],
        ScriptVerificationCoverage {
            definitions: 0,
            called: 0,
            contradictions: 1
        }
    );
}

#[test]
fn previous_scope_is_relative_to_the_use_even_when_forwarded_through_facts() {
    let mut db = Database::default();
    let leaf = "make_fleet = { create_fleet = { effect = { set_location = $WHERE$ } } }";
    let wrapper = "spawn = { make_fleet = { WHERE = $LOCATION$ } }";
    let caller = country_event(
        r#"
        immediate = {
            capital_scope = {
                spawn = { LOCATION = prev }
                spawn = { LOCATION = prevprev }
            }
        }
    "#,
    );
    for split in 0..=2 {
        let scripts = [leaf, wrapper];
        let local = scripts[split..].join("\n");
        let external = scripts[..split].join("\n");
        let library = facts(&db, project(&db, &[(EFFECTS, &external)]));
        let p = project(&db, &[(EFFECTS, &local), (EVENTS, &caller)]);
        p.set_vanilla(&mut db).to(Some(library.into()));
        let errors = diagnostics(&db, p);
        assert_eq!(errors.len(), 1, "split {split}: {errors:?}");
        assert_eq!(errors[0].code, Code::InvalidArgument);
        assert_eq!(&caller[errors[0].location.range.clone()], "prevprev");
    }
}

#[test]
fn different_argument_depths_preserve_a_shared_root() {
    let db = Database::default();
    let body = r#"
        position = {
            create_fleet = { effect = { set_location = $LOCATION$ } }
            capital_scope = {
                create_fleet = { effect = { set_location = $LOCATION$ } }
            }
        }
    "#;
    let caller = country_event(
        "immediate = { position = { LOCATION = root } position = { LOCATION = prev } }",
    );
    let p = project(&db, &[(EFFECTS, body), (EVENTS, &caller)]);
    let errors = diagnostics(&db, p);
    assert_eq!(errors.len(), 2, "{errors:?}");
    assert!(errors.iter().all(|d| d.code == Code::InvalidArgument));
    assert_eq!(&caller[errors[0].location.range.clone()], "root");
    assert_eq!(&caller[errors[1].location.range.clone()], "prev");
}

#[test]
fn guards_distinguish_no_from_omission_and_deferred_values() {
    let db = Database::default();
    let scripts = r#"
        probe = {
            [[FLAG] is_ai = $ON$ ]
            [[!FLAG] is_ai = $OFF$ ]
            is_ai = $FLAG$
        }
        wrapper = {
            probe = { FLAG = yes }
            probe = { FLAG = no }
            probe = {}
            probe = { FLAG = $FORWARD$ }
            probe = { FLAG = no OFF = yes }
        }
    "#;
    let p = project(&db, &[(TRIGGERS, scripts)]);
    let errors = diagnostics(&db, p);
    let names: Vec<_> = errors
        .iter()
        .map(|d| {
            assert_eq!(d.code, Code::MissingArgument);
            let Argument::FieldName(name) = &d.arguments[1] else {
                panic!("{d:?}")
            };
            name.as_str()
        })
        .collect();
    assert_eq!(names, ["ON", "OFF", "FLAG", "OFF"]);
}

#[test]
fn switch_selectors_check_the_trigger_at_the_value() {
    let db = Database::default();
    let body = "choose_ship = { has_ship_flag = $FLAG$ }";
    let caller = country_event(
        r#"
        immediate = {
            switch = { trigger = choose_ship yes = {} }
            inverted_switch = { trigger = choose_ship no = {} }
        }
    "#,
    );
    let p = project(&db, &[(TRIGGERS, body), (EVENTS, &caller)]);
    let errors = diagnostics(&db, p);
    assert_eq!(errors.len(), 4, "{errors:?}");
    for pair in errors.as_chunks::<2>().0 {
        assert_eq!(pair[0].code, Code::ScopeMismatch);
        assert_eq!(pair[1].code, Code::MissingArgument);
        assert_eq!(&body[pair[0].related[0].range.clone()], "has_ship_flag");
        for d in pair {
            assert_eq!(&caller[d.location.range.clone()], "choose_ship");
        }
    }
    assert_eq!(
        script_verification_coverage(&db, p)["scripted_trigger"],
        ScriptVerificationCoverage {
            definitions: 1,
            called: 1,
            contradictions: 2,
        }
    );
}

#[test]
fn a_second_pass_for_event_targets_keeps_calls_under_parameter_selectors() {
    let mut db = Database::default();
    let body = r#"
        check_previous = { prev = { set_ship_flag = x } }
        wrapper = { capital_scope = { $TARGET$ = { check_previous = yes } } }
    "#;
    let unrelated = "other = { event_target:unrelated = { set_country_flag = other } }";
    let p = project(&db, &[(EFFECTS, body)]);
    p.set_complete(&mut db).to(true);
    let file = p.files(&db)[0];
    let check = |db: &Database| {
        let errors: Vec<_> = diagnostics(db, p)
            .iter()
            .filter(|d| d.code == Code::ScopeMismatch)
            .collect();
        assert_eq!(errors.len(), 1, "{errors:?}");
        assert_eq!(&body[errors[0].location.range.clone()], "check_previous");
        assert_eq!(
            script_verification_coverage(db, p)["scripted_effect"].contradictions,
            1
        );
    };
    check(&db);
    file.set_text(&mut db)
        .to(format!("{body}\n{unrelated}").into());
    check(&db);
}

#[test]
fn a_free_alternative_does_not_supply_the_body_location() {
    let db = Database::default();
    let body = "probe = { OR = { has_ship_flag = a always = yes } is_ai = yes }";
    let caller = country_event("trigger = { capital_scope = { probe = yes } }");
    let p = project(&db, &[(TRIGGERS, body), (EVENTS, &caller)]);
    let errors = diagnostics(&db, p);
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(errors[0].code, Code::ScopeMismatch);
    assert_eq!(&body[errors[0].related[0].range.clone()], "is_ai");
}

#[test]
fn dependency_disagreement_leaves_shared_requirements_and_local_shadowing_intact() {
    let mut db = Database::default();
    let library = |name: &str, body: &str| {
        (
            name.to_string(),
            facts(&db, project(&db, &[(TRIGGERS, body)])).into(),
        )
    };
    let a = library(
        "alpha",
        "probe = { has_ship_flag = $FLAG$ root = { has_ship_flag = $COMMON$ } }",
    );
    let b = library(
        "beta",
        "probe = { has_fleet_flag = $OTHER$ root = { has_ship_flag = $COMMON$ } }",
    );
    let caller = country_event("trigger = { probe = { FLAG = ok } }");
    let p = project(&db, &[(TRIGGERS, ""), (EVENTS, &caller)]);
    p.set_dependencies(&mut db).to(vec![b, a]);
    let errors = diagnostics(&db, p);
    assert_eq!(errors.len(), 3, "{errors:?}");
    assert!(
        errors.iter().any(|d| d.code == Code::ConflictingSignatures
            && d.severity == pdx_analysis::Severity::Warning)
    );
    let errors: Vec<_> = errors
        .iter()
        .filter(|d| d.severity == pdx_analysis::Severity::Error)
        .collect();
    assert_eq!(errors[0].code, Code::ScopeMismatch);
    assert!(
        errors[0]
            .arguments
            .contains(&Argument::ScopeSlot("ROOT".into()))
    );
    assert_eq!(errors[1].code, Code::MissingArgument);
    assert!(
        errors[1]
            .arguments
            .contains(&Argument::FieldName("COMMON".into()))
    );
    assert!(errors.iter().all(|d| {
        d.related.is_empty()
            && d.arguments
                .contains(&Argument::Library("alpha, beta".into()))
    }));
    let local = p.files(&db)[0];
    local
        .set_text(&mut db)
        .to("probe = { has_country_flag = $FLAG$ }".into());
    assert!(diagnostics(&db, p).is_empty());
    local.set_text(&mut db).to("probe = {} probe = {}".into());
    assert!(diagnostics(&db, p).iter().all(|d| !matches!(
        d.code,
        Code::ScopeMismatch | Code::UnknownArgument | Code::MissingArgument
    )));
    assert!(!pdx_analysis::callable_scripts(&db, p, "scripted_trigger").contains_key("probe"));
}

#[test]
fn edits_to_a_forwarded_constraint_match_fresh_diagnostics_and_coverage() {
    let mut db = Database::default();
    let caller = country_event("immediate = { wrapper = yes }");
    let build = |db: &Database, body: &str| project(db, &[(EFFECTS, body), (EVENTS, &caller)]);
    let p = build(&db, "");
    let file = p.files(&db)[0];
    for (requirement, count) in [
        ("set_ship_flag", 1),
        ("set_country_flag", 0),
        ("set_fleet_flag", 1),
        ("set_ship_flag", 1),
    ] {
        let body = format!("leaf_probe = {{ {requirement} = x }} wrapper = {{ leaf_probe = yes }}");
        file.set_text(&mut db).to(body.clone().into());
        let fresh = Database::default();
        let other = build(&fresh, &body);
        let errors = diagnostics(&db, p);
        assert_eq!(errors, diagnostics(&fresh, other));
        assert_eq!(errors.len(), count, "{errors:?}");
        if let Some(error) = errors.first() {
            assert_eq!(&body[error.related[0].range.clone()], "leaf_probe");
            assert_eq!(
                error.related[0].range.start,
                body.rfind("leaf_probe").unwrap()
            );
        }
        let coverage = script_verification_coverage(&db, p);
        assert_eq!(coverage, script_verification_coverage(&fresh, other));
        assert_eq!(coverage["scripted_effect"].contradictions, count);
    }
}

#[test]
fn inferred_event_and_previous_chains_are_checked_per_slot() {
    let db = Database::default();
    let caller = r#"
        country_event = { id = test.1 hide_window = yes is_triggered_only = yes
            immediate = { country_event = { id = test.2 scopes = { from = this fromfrom = capital_scope } } }
        }
        country_event = { id = test.2 hide_window = yes is_triggered_only = yes
            immediate = { capital_scope = { owner = { probe = yes } } }
        }
    "#;
    let body = r#"probe = {
        from = { set_country_flag = ok }
        fromfrom = { set_ship_flag = x }
        prevprev = { set_fleet_flag = y }
    }"#;
    let p = project(&db, &[(EFFECTS, body), (EVENTS, caller)]);
    let errors = diagnostics(&db, p);
    assert_eq!(errors.len(), 2, "{errors:?}");
    for (d, (slot, key)) in errors.iter().zip([
        ("FROMFROM", "set_ship_flag"),
        ("PREVPREV", "set_fleet_flag"),
    ]) {
        assert_eq!(d.code, Code::ScopeMismatch);
        assert!(d.arguments.contains(&Argument::ScopeSlot(slot.into())));
        assert_eq!(&body[d.related[0].range.clone()], key);
    }
    assert_eq!(
        script_verification_coverage(&db, p)["scripted_effect"].contradictions,
        1
    );
}

#[test]
fn typed_arguments_check_alternatives_and_leave_block_arguments_opaque() {
    use ParameterType::*;
    let mut db = Database::default();
    let mut vanilla = Facts::default();
    let mut signature = ScriptSignature::default();
    for (name, ty) in [
        ("COUNT", Int),
        ("RATIO", Float),
        ("FLAG", Bool),
        ("CODE", Token),
        ("WHO", Scope(ScopeType::single("country"))),
        ("WHICH", OneOf(vec![Bool, Id("technology".into())])),
        ("TEST", Trigger(ScopeType::single("ship"))),
        ("RUN", Effect(ScopeType::single("country"))),
        ("ACTION", Id("scripted_effect".into())),
    ] {
        signature.parameters.insert(
            name.into(),
            ScriptParameter {
                ty,
                required: Required::Never,
            },
        );
    }
    let scripts = vanilla
        .script_signatures
        .entry("scripted_effect".into())
        .or_default();
    scripts.insert("typed".into(), signature);
    scripts.insert("perform".into(), ScriptSignature::default());
    vanilla
        .ids
        .entry("technology".into())
        .or_default()
        .insert("known".into(), Default::default());
    let source = country_event(
        r#"
        immediate = {
            typed = {
                COUNT = 2 RATIO = 3.5 FLAG = no CODE = x WHO = this
                WHICH = known TEST = { bogus = yes } RUN = { bogus = no }
                ACTION = perform
            }
            typed = { WHICH = yes COUNT = @n RATIO = 1 }
            typed = {
                COUNT = 1.5 RATIO = not_numeric FLAG = 1 CODE = "two words"
                WHO = capital_scope WHICH = wrong_id ACTION = known
            }
        }
    "#,
    );
    let caller = format!("@n = 2\n{source}");
    let p = project(&db, &[(EVENTS, &caller)]);
    p.set_vanilla(&mut db).to(Some(vanilla.into()));
    let actual: Vec<_> = diagnostics(&db, p)
        .iter()
        .map(|d| {
            assert_eq!(d.code, Code::InvalidArgument, "{d:?}");
            &caller[d.location.range.clone()]
        })
        .collect();
    assert_eq!(
        actual,
        [
            "1.5",
            "not_numeric",
            "1",
            "\"two words\"",
            "capital_scope",
            "wrong_id",
            "known"
        ]
    );
}

#[test]
fn repeated_arguments_in_matching_regions_point_to_the_first_spelling() {
    let db = Database::default();
    let body = r#"
        probe = { is_ai = $ENABLED|yes$ }
        wrapper = {
            probe = { [[FLAG] ENABLED = yes ] [[!FLAG] ENABLED = no ] }
            probe = { [[FLAG] ENABLED = no ENABLED = yes ] }
            probe = { [[FLAG] ENABLED = no ] [[FLAG] ENABLED = yes ] }
        }
    "#;
    let p = project(&db, &[(TRIGGERS, body)]);
    let errors = diagnostics(&db, p);
    assert_eq!(errors.len(), 2, "{errors:?}");
    assert_eq!(errors[1].code, Code::DuplicateArgument);
    assert_eq!(
        errors[1].location.range.start,
        body.rfind("ENABLED = yes").unwrap()
    );
    assert_eq!(
        errors[1].related[0].range.start,
        body.rfind("ENABLED = no").unwrap()
    );
}

#[test]
fn forwarding_a_scope_twice_per_layer_does_not_expand_every_call_path() {
    use std::fmt::Write;
    let db = Database::default();
    let mut body =
        String::from("place_0 = { create_fleet = { effect = { set_location = $WHERE$ } } }\n");
    let depth = 24;
    for level in 1..=depth {
        let prior = level - 1;
        writeln!(
            body,
            r#"place_{level} = {{
            owner = {{ place_{prior} = {{ WHERE = $WHERE$ }} }}
            capital_scope = {{ place_{prior} = {{ WHERE = $WHERE$ }} }}
        }}"#
        )
        .unwrap();
    }
    let p = project(&db, &[(EFFECTS, &body)]);
    let library = facts(&db, p);
    let outer =
        &library.script_argument_checks["scripted_effect"][&format!("place_{depth}")]["WHERE"];
    assert!(outer.len() <= 2 * depth + 1, "{} contexts", outer.len());
    for n in 1..=depth {
        for ty in ["country", "colony"] {
            let binding = pdx_analysis::scope::ScopeBinding::Fixed(ScopeType::single(ty));
            assert!(
                outer
                    .iter()
                    .any(|c| c.scope.slots.get(&ScopeSlot::Prev(n)) == Some(&binding)),
                "PREV {n} needs {ty}"
            );
        }
    }
}

#[test]
fn each_relative_use_checks_its_own_expected_type() {
    let mut db = Database::default();
    let body = r#"
        place = {
            create_fleet = { effect = { set_location = $AT$ } }
            owner = { capital_scope = { set_controller = $AT$ } }
        }
    "#;
    let caller = country_event(
        "immediate = { capital_scope = { place = { AT = prev } place = { AT = root } } }",
    );
    for external in [false, true] {
        let p = project(
            &db,
            &[
                (EFFECTS, if external { "" } else { body }),
                (EVENTS, &caller),
            ],
        );
        if external {
            let library = facts(&db, project(&db, &[(EFFECTS, body)]));
            p.set_vanilla(&mut db).to(Some(library.into()));
        }
        let errors = diagnostics(&db, p);
        assert_eq!(errors.len(), 1, "{errors:?}");
        assert_eq!(errors[0].code, Code::InvalidArgument);
        assert_eq!(&caller[errors[0].location.range.clone()], "root");
    }
}

#[test]
fn disabled_regions_do_not_constrain_supplied_values() {
    let mut db = Database::default();
    let body = r#"
        probe = { [[FLAG] is_ai = $VALUE$ ] }
        always_checked = { [[FLAG] is_ai = $VALUE$ ] is_ai = $VALUE|yes$ }
    "#;
    let caller = country_event(
        r#"
        trigger = {
            probe = { VALUE = inactive FLAG = no }
            probe = { VALUE = omitted }
            probe = { VALUE = active FLAG = yes }
            always_checked = { FLAG = no VALUE = bad_default }
        }
    "#,
    );
    for external in [false, true] {
        let p = project(
            &db,
            &[
                (TRIGGERS, if external { "" } else { body }),
                (EVENTS, &caller),
            ],
        );
        if external {
            let library = facts(&db, project(&db, &[(TRIGGERS, body)]));
            p.set_vanilla(&mut db).to(Some(library.into()));
        }
        let errors = diagnostics(&db, p);
        let bad: Vec<_> = errors
            .iter()
            .map(|d| {
                assert_eq!(d.code, Code::InvalidArgument, "{d:?}");
                &caller[d.location.range.clone()]
            })
            .collect();
        assert_eq!(bad, ["active", "bad_default"]);
    }
}

#[test]
fn forwarded_guards_use_the_callers_names_and_constants() {
    let mut db = Database::default();
    let leaf = r#"probe = {
        [[FLAG] is_ai = $X$ ]
        [[!FLAG] has_technology = $X$ ]
    }"#;
    let wrappers = r#"
        select_probe = { probe = { FLAG = $MODE$ X = $VALUE$ } }
        bool_probe = { probe = { FLAG = yes X = $VALUE$ } }
    "#;
    let caller = country_event(
        r#"trigger = {
        select_probe = { MODE = yes VALUE = yes }
        select_probe = { MODE = no VALUE = tech_test }
        select_probe = { MODE = yes VALUE = tech_test }
        select_probe = { MODE = no VALUE = yes }
        bool_probe = { VALUE = tech_test }
    }"#,
    );
    for split in 0..=2 {
        let definitions = [leaf, wrappers];
        let game = project(
            &db,
            &[
                ("common/technology/probe.txt", "tech_test = {}"),
                (TRIGGERS, &definitions[..split].join("\n")),
            ],
        );
        let library = facts(&db, game);
        let p = project(
            &db,
            &[
                (TRIGGERS, &definitions[split..].join("\n")),
                (EVENTS, &caller),
            ],
        );
        p.set_vanilla(&mut db).to(Some(library.into()));
        let errors = diagnostics(&db, p);
        let kinds: Vec<_> = errors
            .iter()
            .map(|d| {
                assert_eq!(d.code, Code::InvalidArgument, "{d:?}");
                let Argument::ExpectedKind(kind) = &d.arguments[2] else {
                    panic!("{d:?}")
                };
                kind.as_str()
            })
            .collect();
        assert_eq!(kinds, ["bool", "technology", "bool"], "split {split}");
    }
}

#[test]
fn a_disabled_forwarded_use_does_not_conflict_with_an_active_type() {
    let mut db = Database::default();
    let leaf = "leaf_probe = { [[FLAG] is_ai = $X$ ] }";
    let wrapper = "wrapper = { leaf_probe = { FLAG = no X = $X$ } has_technology = $X$ }";
    let caller =
        country_event("trigger = { wrapper = { X = tech_test } wrapper = { X = invalid } }");
    for split in 0..=2 {
        let definitions = [leaf, wrapper];
        let game = project(
            &db,
            &[
                ("common/technology/probe.txt", "tech_test = {}"),
                (TRIGGERS, &definitions[..split].join("\n")),
            ],
        );
        let library = facts(&db, game);
        let p = project(
            &db,
            &[
                (TRIGGERS, &definitions[split..].join("\n")),
                (EVENTS, &caller),
            ],
        );
        p.set_vanilla(&mut db).to(Some(library.into()));
        let errors = diagnostics(&db, p);
        assert_eq!(errors.len(), 1, "split {split}: {errors:?}");
        assert_eq!(errors[0].code, Code::InvalidArgument);
        assert_eq!(&caller[errors[0].location.range.clone()], "invalid");
    }
}

#[test]
fn a_relative_selector_can_meet_disjoint_requirements_in_distinct_scopes() {
    let db = Database::default();
    let body = r#"
        probe = {
            $AT$ = { set_country_flag = x }
            capital_scope = { $AT$ = { set_planet_flag = y } }
        }
    "#;
    let caller = country_event("immediate = { probe = { AT = this } probe = { AT = root } }");
    let p = project(&db, &[(EFFECTS, body), (EVENTS, &caller)]);
    let errors = diagnostics(&db, p);
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(errors[0].code, Code::InvalidArgument);
    assert_eq!(&caller[errors[0].location.range.clone()], "root");
}

#[test]
fn a_selector_inside_root_and_outside_it_can_have_different_types() {
    let db = Database::default();
    let body = "relative = { root = { is_ship = $VALUE$ } has_sensor_link_from = $VALUE$ }";
    let caller = r#"
        ship_event = {
            id = test.1 hide_window = yes is_triggered_only = yes
            trigger = { owner = { relative = { VALUE = this } relative = { VALUE = root } } }
        }
    "#;
    let p = project(&db, &[(TRIGGERS, body), (EVENTS, caller)]);
    let errors = diagnostics(&db, p);
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(errors[0].code, Code::InvalidArgument);
    assert_eq!(&caller[errors[0].location.range.clone()], "root");
}

#[test]
fn guarded_forwarding_cycles_keep_checks_for_each_active_branch() {
    let mut db = Database::default();
    let definitions = r#"
        first = {
            has_technology = $X$
            [[PASS] second = { Y = $X$ } ]
        }
        second = {
            [[MODE] root = { has_active_building = $Y$ } ]
            [[!MODE] first = { X = $Y$ } ]
        }
    "#;
    let caller = country_event(
        r#"trigger = {
        second = { Y = tech_probe }
        second = { Y = nonexistent_tech }
        second = { MODE = yes Y = building_probe }
        second = { MODE = yes Y = tech_probe }
    }"#,
    );
    for imported in [false, true] {
        let game = project(
            &db,
            &[
                ("common/technology/test.txt", "tech_probe = {}"),
                ("common/buildings/test.txt", "building_probe = {}"),
                (TRIGGERS, if imported { definitions } else { "" }),
            ],
        );
        let library = facts(&db, game);
        let p = project(
            &db,
            &[
                (EVENTS, &caller),
                (TRIGGERS, if imported { "" } else { definitions }),
            ],
        );
        p.set_vanilla(&mut db).to(Some(library.into()));
        let errors = diagnostics(&db, p);
        let bad: Vec<_> = errors
            .iter()
            .map(|d| {
                assert_eq!(d.code, Code::InvalidArgument, "{d:?}");
                &caller[d.location.range.clone()]
            })
            .collect();
        assert_eq!(bad, ["nonexistent_tech", "tech_probe"]);
    }
}

#[test]
fn localization_arguments_apply_the_rule_template_across_forwarding() {
    let mut db = Database::default();
    let rules = std::sync::Arc::new(
        pdx_rules::Rules::load(&[(
            "template.cwt",
            r#"
        types = { type[scripted_trigger] = { path = "game/common/scripted_triggers" } }
        scripted_trigger = {
            ## cardinality = 0..inf
            alias_name[trigger] = alias_match_left[trigger]
        }
        alias[trigger:category] = localisation|pop_cat_$
    "#,
        )])
        .unwrap(),
    );
    let definitions = "probe = { category = $NAME$ } wrapper = { probe = { NAME = $VALUE$ } }";
    let caller = "caller = { wrapper = { VALUE = worker } wrapper = { VALUE = missing } }";
    for imported in [false, true] {
        let game = project(
            &db,
            &[
                (TRIGGERS, if imported { definitions } else { "" }),
                (
                    "localisation/test_l_english.yml",
                    "\u{feff}l_english:\n pop_cat_worker: \"Worker\"\n missing: \"Unrelated\"\n",
                ),
            ],
        );
        game.set_rules(&mut db).to(rules.clone());
        let library = facts(&db, game);
        let p = project(
            &db,
            &[
                (TRIGGERS, caller),
                (
                    "common/scripted_triggers/defs.txt",
                    if imported { "" } else { definitions },
                ),
            ],
        );
        p.set_rules(&mut db).to(rules.clone());
        p.set_vanilla(&mut db).to(Some(library.into()));
        let errors = diagnostics(&db, p);
        assert_eq!(errors.len(), 1, "{errors:?}");
        assert_eq!(errors[0].code, Code::InvalidArgument);
        assert_eq!(&caller[errors[0].location.range.clone()], "missing");
    }
}

#[test]
fn interpolated_strings_accept_spaces_but_identifier_fragments_require_tokens() {
    let db = Database::default();
    let body = r#"
        greet = { log = "Hello $WHO$" }
        mark = { set_country_flag = prefix_$WHO$ }
        wrapper = {
            greet = { WHO = "United Nations" }
            mark = { WHO = "United Nations" }
        }
    "#;
    let p = project(&db, &[(EFFECTS, body)]);
    let errors = diagnostics(&db, p);
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(errors[0].code, Code::InvalidArgument);
    assert_eq!(
        errors[0].location.range.start,
        body.rfind("\"United Nations\"").unwrap()
    );
}

#[test]
fn recursive_forwarding_translates_guards_and_scope_pushes_together() {
    let mut db = Database::default();
    let body = r#"
        place = {
            [[ON_PLANET] $AT$ = { set_planet_flag = marker } ]
            [[!ON_PLANET] root = { capital_scope = {
                place = { ON_PLANET = $NEXT$ NEXT = yes AT = $AT$ }
            } } ]
        }
    "#;
    let game = project(&db, &[(EFFECTS, body)]);
    let library = facts(&db, game);
    let caller = country_event(
        r#"immediate = {
            place = { NEXT = yes AT = this }
            place = { NEXT = no AT = this }
            place = { NEXT = no AT = root }
            place = { ON_PLANET = yes AT = this }
        }"#,
    );
    let p = project(&db, &[(EVENTS, &caller)]);
    p.set_vanilla(&mut db).to(Some(library.into()));
    let errors = diagnostics(&db, p);
    assert_eq!(errors.len(), 2, "{errors:?}");
    assert!(errors.iter().all(|d| d.code == Code::InvalidArgument));
    assert_eq!(&caller[errors[0].location.range.clone()], "root");
    assert_eq!(
        errors[1].location.range.start,
        caller.rfind("this").unwrap()
    );
}

#[test]
fn repeated_recursive_pushes_keep_the_changed_scope_without_an_infinite_stack() {
    let db = Database::default();
    let body = r#"
        visit = {
            $AT$ = { set_country_flag = marker }
            root = { visit = { AT = $AT$ } }
        }
    "#;
    let p = project(&db, &[(EFFECTS, body)]);
    let library = facts(&db, p);
    let checks = &library.script_argument_checks["scripted_effect"]["visit"]["AT"];
    assert_eq!(checks.len(), 2, "{checks:?}");
    let nested = checks.iter().find(|check| check.scope.pushes == 1).unwrap();
    assert_eq!(
        nested.scope.slots[&ScopeSlot::This],
        pdx_analysis::scope::ScopeBinding::Caller(ScopeSlot::Root)
    );
}

#[test]
fn dependencies_keep_the_shared_guarded_argument_check() {
    let mut db = Database::default();
    let library = |name: &str, body: &str| {
        (
            name.to_owned(),
            facts(&db, project(&db, &[(TRIGGERS, body)])).into(),
        )
    };
    let deps = vec![
        library("a", "probe = { [[MODE] is_ai = $VALUE$ ] }"),
        library(
            "b",
            "probe = { [[MODE] is_ai = $VALUE$ ] [[OTHER] is_ai = $VALUE$ ] }",
        ),
    ];
    let caller = country_event(
        "trigger = { probe = { MODE = yes VALUE = bad } probe = { OTHER = yes VALUE = ignored } }",
    );
    let p = project(&db, &[(EVENTS, &caller)]);
    p.set_dependencies(&mut db).to(deps);
    let errors = diagnostics(&db, p);
    let invalid: Vec<_> = errors
        .iter()
        .filter(|d| d.code == Code::InvalidArgument)
        .map(|d| &caller[d.location.range.clone()])
        .collect();
    assert_eq!(invalid, ["bad"], "{errors:?}");
}

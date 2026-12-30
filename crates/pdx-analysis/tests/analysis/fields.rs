use pdx_analysis::{
    Argument, Code, Database, Diagnostic, File, Project, Severity, definitions, diagnostics,
    resolved_references, value_sets,
};
use pdx_rules::Rules;
use std::sync::Arc;

fn check(path: &str, source: &str, rules: Arc<Rules>) -> Vec<Diagnostic> {
    let db = Database::default();
    let file = File::new(&db, path.into(), source.into());
    let project = Project::new(&db, path.into(), vec![file], rules);
    diagnostics(&db, project).clone()
}

fn technology(fields: &str) -> Vec<Diagnostic> {
    check(
        "mod.pdx",
        &format!("tech_probe: technology = {{ {fields} }}"),
        pdx_rules::bundled(),
    )
}

#[test]
fn empty_technology_in_both_formats() {
    for (path, source) in [
        ("common/technology/test.txt", "# λ\ntech_probe = {}"),
        ("mod.pdx", "# λ\ntech_probe: technology = {}"),
    ] {
        let errors = check(path, source, pdx_rules::bundled());
        assert_eq!(errors.len(), 3, "{errors:?}");
        for (error, field) in errors.iter().zip(["area", "tier", "category"]) {
            assert_eq!(error.code, Code::MissingField);
            assert_eq!(error.severity, Severity::Error);
            assert_eq!(error.arguments, [Argument::FieldName(field.into())]);
            assert_eq!(&source[error.location.range.clone()], "tech_probe");
        }
    }
}

#[test]
fn soft_minimum_and_alternative_cost_forms() {
    let base = "area = physics tier = 1 category = { computing } weight = 10";
    let errors = technology(base);
    assert_eq!(errors.len(), 1);
    assert_eq!(errors[0].severity, Severity::Warning);
    assert_eq!(errors[0].arguments, [Argument::FieldName("cost".into())]);
    for form in ["cost = 1", "cost = { factor = 2 }", "start_tech = yes"] {
        assert!(technology(&format!("{base} {form}")).is_empty());
    }
}

#[test]
fn runtime_fields_only_suppress_local_minima() {
    for dynamic in ["inline_script = x", "[[PARAM] area = physics ]"] {
        assert!(technology(dynamic).is_empty());
        let errors = technology(&format!(
            "{dynamic} bogus = yes prereqfor_desc = {{ foo = {{}} }}"
        ));
        assert_eq!(errors.len(), 2, "{errors:?}");
        assert_eq!(errors[0].code, Code::UnknownField);
        assert_eq!(errors[1].arguments, [Argument::FieldName("title".into())]);
    }
}

fn custom(body: &str, fields: &str) -> Vec<Diagnostic> {
    let rules = Rules::load(&[("test.cwt",&format!("types = {{ type[test] = {{ path = game/common/test }} }}\nenums = {{ enum[x] = {{ known }} }}\ntest = {{\n{body}\n}}"))]).unwrap();
    check(
        "mod.pdx",
        &format!("a: test = {{ {fields} }}"),
        rules.into(),
    )
}

#[test]
fn parameterized_keys_can_supply_local_requirements() {
    assert!(custom("float = {}", "$WEIGHT$ = {}").is_empty());
    assert!(custom("<test> = int", "$TYPE$_research = 1").is_empty());
    let errors = custom("## cardinality = 2..inf\nfloat = {}", "$WEIGHT$ = {}");
    assert_eq!(errors.len(), 1);
    assert_eq!(errors[0].code, Code::MissingField);
    let errors = custom("required = int", "$TYPE$_research = 1");
    assert_eq!(errors.len(), 1);
    assert_eq!(errors[0].code, Code::MissingField);
}

#[test]
fn computed_keys_match_shapes_after_literals() {
    for key in ["<test>", "enum[x]", "scalar", "enum[x]_hull_mult"] {
        assert!(
            custom(
                &format!("{key} = int\nfixed_hull_mult = int"),
                "fixed_hull_mult = 1 other_hull_mult = 2"
            )
            .is_empty()
        );
    }
    let errors = custom(
        "int = int\nenum[x]_hull_mult = int",
        "-1 = 2 other_hull_mult = 3 other = 4",
    );
    assert_eq!(errors.len(), 1);
    assert_eq!(errors[0].code, Code::UnknownField);
}

#[test]
fn each_excess_key_points_back_to_first_in_same_block() {
    let errors = custom(
        "## severity = warning\n## cardinality = 1..2\nx = int",
        "x = 1 x = 2 x = 3 x = 4",
    );
    assert_eq!(errors.len(), 2);
    for (error, offset) in errors.iter().zip([24, 30]) {
        assert_eq!(error.code, Code::DuplicateField);
        assert_eq!(error.severity, Severity::Warning);
        assert_eq!(error.location.range, offset..offset + 1);
        assert_eq!(error.related[0].range, 12..13);
    }
}

#[test]
fn hidden_triggered_events_do_not_require_titles() {
    let source = "country_event = { id = test.1 is_triggered_only = yes hide_window = yes }";
    assert!(check("events/test.txt", source, pdx_rules::bundled()).is_empty());
}

#[test]
fn absent_selectors_distinguish_traits_and_civics() {
    let db = Database::default();
    let file = File::new(&db,"mod.pdx".into(),"a: trait = {} b: trait = { leader_class = { scientist } } c: civic_or_origin = {} d: civic_or_origin = { is_origin = yes }".into());
    let project = Project::new(&db, "mod.pdx".into(), vec![file], pdx_rules::bundled());
    let index = &pdx_analysis::definitions(&db, project).index;
    assert!(index["trait"]["a"][0].subtypes.contains("species_trait"));
    assert!(!index["trait"]["b"][0].subtypes.contains("species_trait"));
    assert!(index["civic_or_origin"]["c"][0].subtypes.contains("civic"));
    assert!(!index["civic_or_origin"]["d"][0].subtypes.contains("civic"));
}

#[test]
fn block_alternatives_are_selected_per_occurrence() {
    let body = "## cardinality = 1..2\nfoo = { a = int }\n## cardinality = 1..2\nfoo = { b = int }";
    assert!(custom(body, "foo = { b = 1 } foo = { a = 2 }").is_empty());
    let errors = custom(body, "foo = { b = 1 extra = 2 }");
    assert_eq!(errors.len(), 1);
    assert_eq!(errors[0].arguments, [Argument::FieldName("extra".into())]);
}

#[test]
fn nested_alternatives_keep_only_the_winning_names_and_references() {
    let db = Database::default();
    let rules = Rules::load(&[(
        "test.cwt",
        r#"
        types = { type[test] = { path = game/common/test } type[planet] = { path = planets } type[country] = { path = countries } }
        test = {
            choice = { save = value_set[rejected] ref = <planet> child = { x = int } }
            choice = { save = value_set[kept] ref = <country> child = { y = int } }
            required = int
        }
    "#,
    )])
    .unwrap();
    let source = "home: planet = {} home: country = {}
        probe: test = {
            before = 1
            choice = { save = flag ref = home child = { y = wrong } }
            after = 2
        }";
    let file = File::new(&db, "mod.pdx".into(), source.into());
    let project = Project::builder("mod.pdx".into(), vec![file], rules.into())
        .complete(true)
        .new(&db);
    let errors: Vec<_> = diagnostics(&db, project)
        .iter()
        .map(|d| (d.code, &source[d.location.range.clone()]))
        .collect();
    assert_eq!(
        errors,
        [
            (Code::UnknownField, "before"),
            (Code::InvalidValue, "wrong"),
            (Code::UnknownField, "after"),
            (Code::MissingField, "probe"),
        ]
    );
    let names = value_sets(&db, project);
    assert_eq!(names.len(), 1);
    assert!(names["kept"].contains("flag"));
    let sites = resolved_references(&db, project);
    assert_eq!(sites.len(), 1);
    assert_eq!(sites[0].expected, "country");
}

#[test]
fn primitive_computed_keys_require_valid_shapes() {
    assert!(custom("float = int\nbool = int", "1.5 = 2 yes = 1").is_empty());
    for (rule, field) in [("float", "NaN"), ("bool", "true")] {
        assert_eq!(
            custom(&format!("{rule} = int"), &format!("{field} = 2"))[0].code,
            Code::UnknownField
        );
    }
}

#[test]
fn field_severity_overrides_type_default() {
    for kind in [
        "## severity = warning\ntype[test] = { path = game/common/test }",
        "type[test] = { path = game/common/test severity = warning }",
    ] {
        let rules = Rules::load(&[("test.cwt",&format!("types = {{\n{kind}\n}}\ntest = {{ x = int nested = {{ y = int }}\n## severity = error\nz = int }}"))]).unwrap();
        let errors = check(
            "mod.pdx",
            "a: test = { x = 1 x = 2 nested = {} extra = 1 }",
            rules.into(),
        );
        assert_eq!(
            errors.iter().map(|d| d.severity).collect::<Vec<_>>(),
            [
                Severity::Warning,
                Severity::Warning,
                Severity::Warning,
                Severity::Error
            ]
        );
    }
}

#[test]
fn competing_computed_keys_use_known_membership() {
    let rules = Arc::new(
        Rules::load(&[(
            "test.cwt",
            "types = { type[test] = { path = game/common/test } }
        enums = { enum[left] = { a } enum[right] = { b } }
        test = { enum[left] = int enum[right] = int required = int }",
        )])
        .unwrap(),
    );
    assert!(
        check(
            "mod.pdx",
            "x: test = { b = 2 a = 1 required = 3 }",
            rules.clone()
        )
        .is_empty()
    );
    let errors = check(
        "mod.pdx",
        "x: test = { a = 1 a = 2 b = 3 required = 4 }",
        rules.clone(),
    );
    assert_eq!(errors.len(), 1);
    assert_eq!(errors[0].code, Code::DuplicateField);
    let errors = check("mod.pdx", "x: test = { unlisted = 1 other = 2 }", rules);
    assert_eq!(errors.len(), 1);
    assert_eq!(
        errors[0].arguments,
        [Argument::FieldName("required".into())]
    );
}

#[test]
fn comparisons_require_a_compatible_alternative() {
    for op in [">", "<", ">=", "<=", "!="] {
        let field = format!("num_pops {op} 4");
        assert!(custom("num_pops == int", &field).is_empty());
        let errors = custom("num_pops = int", &field);
        assert_eq!(errors.len(), 1);
        assert_eq!(errors[0].code, Code::InvalidOperator);
        assert_eq!(
            &format!("a: test = {{ {field} }}")[errors[0].location.range.clone()],
            op
        );
    }
    let body = "x = int\nx == bool";
    assert!(custom(body, "x = 4").is_empty());
    assert!(custom(body, "x != yes").is_empty());
    let errors = custom(body, "x > 4");
    assert_eq!(errors.len(), 1);
    assert_eq!(errors[0].arguments, [Argument::ExpectedForm("bool".into())]);
}

#[test]
fn a_not_equal_rule_accepts_only_that_comparison() {
    let body = "## cardinality = 0..1\nx = int\n## cardinality = 0..1\nx != int";
    for valid in ["", "x = 4", "x != 4"] {
        assert!(custom(body, valid).is_empty(), "{valid}");
    }
    for (invalid, code) in [
        ("x > 4", Code::InvalidOperator),
        ("x < 4", Code::InvalidOperator),
        ("x >= 4", Code::InvalidOperator),
        ("x <= 4", Code::InvalidOperator),
        ("x != yes", Code::InvalidValue),
        ("x != 4 x = 5", Code::DuplicateField),
    ] {
        let errors = custom(body, invalid);
        assert_eq!(errors.len(), 1, "{invalid}: {errors:?}");
        assert_eq!(errors[0].code, code, "{invalid}");
    }
}

#[test]
fn value_forms_check_ranges_colours_and_shapes() {
    for (form, valid, invalid) in [
        ("int[-1..100]", "-1", "101"),
        ("float(0..1]", "1", "0"),
        ("float", "-1.5", "NaN"),
        ("enum[x]", "KNOWN", "other"),
        ("bool", "Yes", "maybe"),
        ("localisation|pop_cat_$", "unknown", "{}"),
        ("colour[hsv]", "hsv { 0.05 0.65 1.4 }", "hsv { 0 1.5 1 }"),
        ("fixed", "fixed", "other"),
        ("percentage_field", "12.5%", "abc%"),
        ("colour[rgb]", "rgb { 0 255 10 }", "rgb { 0 256 10 }"),
        ("colour[hsv]", "hsv { 0 0.5 1 1 }", "rgb { 0 1 1 }"),
        ("colour_field", "rgb { 1 2 3 4 }", "hsv { 1 2 }"),
        ("scalar", "a", "{}"),
        ("<test>", "unknown", "{}"),
        ("value_field", "unknown", "{}"),
        ("{}", "{}", "name"),
    ] {
        let rule = format!("x = {form}");
        let check = |value| custom(&rule, &format!("x = {value}"));
        let errors = check(valid);
        assert!(errors.is_empty(), "{form}: {errors:?}");
        let errors = check(invalid);
        assert_eq!(errors.len(), 1, "{form}: {errors:?}");
        assert_eq!(errors[0].code, Code::InvalidValue, "{form}");
        assert_eq!(errors[0].severity, Severity::Error);
    }
}

#[test]
fn deferred_values_and_scalar_alternatives() {
    let body = "energy = int[-1..100]\nenergy = unlimited";
    for value in ["@tier1cost", "@[ 1 + 2 ]", "$AMOUNT$", "unlimited", "100"] {
        let errors = custom(body, &format!("energy = {value}"));
        assert!(errors.is_empty(), "{value}: {errors:?}");
    }
    let errors = custom(body, "energy = 101");
    assert_eq!(errors.len(), 1);
    assert_eq!(
        errors[0].arguments,
        [
            Argument::ExpectedForm("int[-1..100]".into()),
            Argument::ExpectedForm("unlimited".into())
        ]
    );
}

#[test]
fn value_and_operator_severity_controls_emission() {
    for (annotation, expected) in [
        ("", Severity::Warning),
        ("## severity = info", Severity::Info),
        ("## severity = error", Severity::Error),
    ] {
        let config = format!(
            "types = {{ type[test] = {{ path = game/common/test severity = warning }} }}
test = {{
    {annotation}
    x = int
    {annotation}
    y = int
}}"
        );
        let rules = Rules::load(&[("test.cwt", &config)]).unwrap();
        let db = Database::default();
        let file = File::new(&db, "mod.pdx".into(), "a: test = { x = bad y > 1 }".into());
        let project = Project::new(&db, "mod.pdx".into(), vec![file], rules.into());
        let actual: Vec<_> = diagnostics(&db, project)
            .iter()
            .map(|d| (d.code, d.severity))
            .collect();
        assert_eq!(
            actual,
            [
                (Code::InvalidValue, expected),
                (Code::InvalidOperator, expected)
            ]
        );
        assert_eq!(
            pdx_analysis::checked_mod(&db, project).is_some(),
            expected != Severity::Error
        );
    }
}

#[test]
fn bundled_triggers_prefer_exact_aliases_and_defer_scripted_calls() {
    let errors = technology(
        "area = physics tier = 1 category = { computing } cost = 1 weight = 10
        potential = {
            is_nomadic = {}
            has_technology = tech_x
            my_scripted_trigger = yes
            owner = { is_ai = no }
            is_nomadic = $AMOUNT$
            [[PARAM] is_nomadic = {} ]
        }",
    );
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(errors[0].code, Code::InvalidValue);
    assert_eq!(errors[0].arguments, [Argument::ExpectedForm("bool".into())]);
}

fn nested_effects(db: &Database, inner: &str, following: &str) -> [(Project, usize); 2] {
    const DEPTH: usize = 800;
    let path = "common/scripted_effects/example.txt";
    let effects = |body: &str| {
        let source = format!("first = {{ {body} }}\nsecond = {{ {following} }}");
        File::new(db, path.into(), source.into())
    };
    let literal = effects(&format!(
        "{}{inner}{}",
        "hidden_effect = { ".repeat(DEPTH),
        " }".repeat(DEPTH),
    ));

    let mut expanded = Vec::new();
    let mut body = inner.to_owned();
    for i in 0..DEPTH {
        expanded.push(File::new(
            db,
            format!("common/inline_scripts/level_{i}.txt").into(),
            format!("hidden_effect = {{ {body} }}").into(),
        ));
        body = format!("inline_script = level_{i}");
    }
    expanded.push(effects(&body));

    let project = |files| Project::new(db, path.into(), files, pdx_rules::bundled());
    [(project(vec![literal]), 0), (project(expanded), DEPTH)]
}

#[test]
fn deeply_nested_scripted_effects() {
    let db = Database::default();
    for (project, calls) in nested_effects(
        &db,
        "set_country_flag = example",
        "set_country_flag = after",
    ) {
        let defs = definitions(&db, project);
        assert_eq!(defs.index["scripted_effect"].len(), 2);
        assert_eq!(defs.inline.expanded, calls);
        assert!(diagnostics(&db, project).is_empty());
        assert_eq!(
            value_sets(&db, project)["country_flag"],
            ["example".into(), "after".into()].into()
        );
    }
}

#[test]
fn deeply_nested_errors_precede_the_next_definition() {
    let db = Database::default();
    for (project, calls) in nested_effects(
        &db,
        "country_event = {}",
        "trigger_megastructure_icon = maybe",
    ) {
        let errors = diagnostics(&db, project);
        let [inner, following] = errors.as_slice() else {
            panic!("expected two errors, got {errors:?}");
        };
        assert_eq!(inner.code, Code::MissingField);
        assert_eq!(inner.arguments, [Argument::FieldName("id".into())]);
        assert_eq!(following.code, Code::InvalidValue);
        assert_eq!(following.arguments, [Argument::ExpectedForm("bool".into())]);
        if calls > 0 {
            assert_eq!(
                inner.related[0].path.to_str(),
                Some("common/inline_scripts/level_0.txt")
            );
        }
    }
}

#[test]
fn nested_effect_and_inline_script_require_fields_at_the_call() {
    let source = "a: scripted_effect = {
        if = { limit = { is_nomadic = yes } country_event = {} }
        inline_script = {}
        inline_script = { script = example arg = yes }
        unknown_effect = { arbitrary = 1 }
    }";
    let errors = check("mod.pdx", source, pdx_rules::bundled());
    assert_eq!(errors.len(), 2, "{errors:?}");
    for (error, (call, field)) in errors
        .iter()
        .zip([("country_event", "id"), ("inline_script", "script")])
    {
        assert_eq!(error.code, Code::MissingField);
        assert_eq!(&source[error.location.range.clone()], call);
        assert_eq!(error.arguments, [Argument::FieldName(field.into())]);
    }
}

fn aliases(config: &str, source: &str) -> Vec<Diagnostic> {
    let config = format!("types = {{ type[test] = {{ path = game/common/test }} }}\n{config}");
    let rules = Rules::load(&[("test.cwt", &config)]).unwrap();
    check(
        "mod.pdx",
        &format!("a: test = {{ {source} }}"),
        rules.into(),
    )
}

#[test]
fn alias_alternatives_recurse_and_closed_categories_reject_unknown_keys() {
    let errors = aliases(
        "
        test = { alias_name[action] = alias_match_left[action] }
        alias[action:run] = { x = int }
        alias[action:run] = { y = bool }
        alias[action:loop] = single_alias_right[cycle]
        single_alias[cycle] = single_alias_right[cycle]
        alias[action:nest] = single_alias_right[node]
        single_alias[node] = {
            ## cardinality = 0..1
            child = single_alias_right[node]
            flag = bool
        }",
        "run = { y = yes } run = { x = 1 } loop = {} nest = { flag = yes child = { flag = no flag = yes } } other = yes",
    );
    assert_eq!(
        errors.iter().map(|d| d.code).collect::<Vec<_>>(),
        [Code::DuplicateField, Code::UnknownField]
    );
}

#[test]
fn computed_aliases_check_shape_and_injected_fields_share_the_block() {
    let errors = aliases(
        "
        enums = { enum[x] = { known } }
        test = { alias_name[action] = alias_match_left[action] }
        shared = { flag = bool }
        ## inject = test.cwt@shared/*
        alias[action:apply] = { alias_name[modifier_rule] = alias_match_left[modifier_rule] }
        alias[modifier_rule:enum[x]] = float
        alias[modifier_rule:special] = bool",
        "apply = { flag = yes unknown = 1 special = no bad = {} }",
    );
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(
        errors[0].arguments,
        [Argument::ExpectedForm("float".into())]
    );
}

#[test]
fn exact_aliases_can_share_a_literal_or_satisfy_an_enum_requirement() {
    let errors = aliases(
        "enums = { enum[weight_or_base] = { weight base } }
        test = {
            enum[weight_or_base] = float
            name = random
            AI_weight = int
            alias_name[settings] = alias_match_left[settings]
        }
        alias[settings:base] = float
        alias[settings:name] = { key = scalar }",
        "base = 1 name = { key = example } ai_weight = 2",
    );
    assert!(errors.is_empty(), "{errors:?}");
}

#[test]
fn alias_shape_errors_do_not_name_scopes() {
    let errors = aliases(
        "scopes = { country = {} }
        test = { alias_name[action] = alias_match_left[action] }
        alias[action:target] = scope[country]",
        "target = {}",
    );
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(
        errors[0].arguments,
        [Argument::ExpectedForm("scalar".into())]
    );
}

#[test]
fn literal_aliases_ignore_ascii_case_in_open_and_closed_categories() {
    let errors = aliases(
        "test = { alias_name[settings] = alias_match_left[settings] }
        alias[settings:Base] = float",
        "BASE = 1 base = 2",
    );
    assert!(errors.is_empty(), "{errors:?}");
    let errors = check(
        "mod.pdx",
        "a: scripted_trigger = { IS_NOMADIC = {} }",
        pdx_rules::bundled(),
    );
    assert_eq!(errors.len(), 1);
    assert_eq!(errors[0].arguments, [Argument::ExpectedForm("bool".into())]);
}

#[test]
fn known_computed_alias_beats_a_shape_only_field() {
    let errors = aliases(
        "enums = { enum[x] = { known } }
        test = {
            ## cardinality = 0..inf
            scalar = int
            alias_name[action] = alias_match_left[action]
        }
        alias[action:enum[x]] = { flag = bool }",
        "known = { flag = yes } other = 1 known = {}",
    );
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(errors[0].code, Code::MissingField);
    assert_eq!(errors[0].arguments, [Argument::FieldName("flag".into())]);
}

#[test]
fn mixed_effect_blocks_defer_scope_links_but_check_known_modifiers() {
    let errors = check(
        "mod.pdx",
        "a: scripted_effect = { random_list = { 50 = { planet.owner = {} modifier = { factor = {} } } } }",
        pdx_rules::bundled(),
    );
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(
        errors[0].arguments,
        [Argument::ExpectedForm("value_field".into())]
    );
}

#[test]
fn parameterized_operator_can_supply_a_required_field() {
    let fields = "value $RELATION$ $FINAL_VALUE$";
    for incomplete in ["value", "value $OP$", "value wrong 2"] {
        assert_eq!(
            custom("value == int", incomplete)[0].code,
            Code::MissingField
        );
    }
    let errors = custom("value == int\nother = int", fields);
    assert_eq!(errors.len(), 1);
    assert_eq!(errors[0].arguments, [Argument::FieldName("other".into())]);
}

#[test]
fn inline_scripts_can_select_a_subtype_in_either_order() {
    let check_fields = |fields: &str| {
        check(
            "common/megastructures/test.txt",
            &format!("example = {{ {fields} }}"),
            pdx_rules::bundled(),
        )
        .into_iter()
        .filter(|d| d.code == Code::UnknownField)
        .collect::<Vec<_>>()
    };
    for fields in [
        "inline_script = x show_prereqs = yes",
        "show_prereqs = yes inline_script = x",
    ] {
        let errors = check_fields(&format!("{fields} unrelated = yes"));
        assert_eq!(errors.len(), 1);
        assert_eq!(
            errors[0].arguments,
            [Argument::FieldName("unrelated".into())]
        );
    }
    assert_eq!(check_fields("show_prereqs = yes").len(), 1);
}

#[test]
fn a_field_with_no_allowed_use_is_forbidden_even_when_repeated() {
    let rules: Arc<Rules> = Rules::load(&[(
        "test.cwt",
        "types = { type[test] = { path = game/common/test } }
        test = {
            ## severity = info
            ## cardinality = 0..0
            never = int
            ## cardinality = 0..1
            once = int
        }",
    )])
    .unwrap()
    .into();
    let errors = check(
        "mod.pdx",
        "x: test = { never = 1 never = 2 once = 1 once = 2 }",
        rules,
    );
    let found: Vec<_> = errors.iter().map(|d| (d.code, d.severity)).collect();
    assert_eq!(
        found,
        [
            (Code::ForbiddenField, Severity::Info),
            (Code::ForbiddenField, Severity::Info),
            (Code::DuplicateField, Severity::Error)
        ]
    );
}

#[test]
fn scope_links_preserve_known_slots_through_wrappers_and_unknown_targets() {
    let source = r#"country_event: event = {
        id = test.1 hide_window = yes is_triggered_only = yes
        immediate = {
            capital_scope = {
                owner = {
                    hidden_effect = {
                        set_country_flag = valid
                        prev = { set_country_flag = wrong }
                    }
                }
                capital_scope = {}
            }
            event_target:probe = {
                set_country_flag = unknown
                root = { set_planet_flag = wrong }
            }
            set_country_flag = valid
        }
    }"#;
    let errors = check("mod.pdx", source, pdx_rules::bundled());
    assert_eq!(errors.len(), 3, "{errors:?}");
    for (error, (key, found)) in errors.iter().zip([
        ("set_country_flag", "colony"),
        ("capital_scope", "colony"),
        ("set_planet_flag", "country"),
    ]) {
        assert_eq!(error.code, Code::ScopeMismatch);
        assert_eq!(error.severity, Severity::Error);
        assert_eq!(&source[error.location.range.clone()], key);
        assert_eq!(
            error.arguments.last(),
            Some(&Argument::ScopeType(found.into()))
        );
        assert!(error.scope_source.is_some());
    }
}

#[test]
fn replacements_keep_unmentioned_slots_and_expand_scope_groups() {
    let rules = Rules::load(&[(
        "test.cwt",
        r#"
        types = { type[test] = { path = game/common/test } }
        scope_groups = { places = { planet system } }
        alias[trigger:scope_field] = { alias_name[trigger] = alias_match_left[trigger] }
        ## scopes = country
        alias[trigger:country_only] = bool
        ## scopes = system
        alias[trigger:system_only] = bool
        ## replace_scopes = { this = planet root = country from = scope_group[places] }
        test = {
            ## replace_scopes = { this = ship }
            potential = { alias_name[trigger] = alias_match_left[trigger] }
        }
    "#,
    )])
    .unwrap();
    let source = r#"a: test = { potential = {
        country_only = yes
        root = { country_only = yes system_only = yes }
        from = { system_only = yes country_only = yes }
    } }"#;
    let errors = check("mod.pdx", source, rules.into());
    assert_eq!(errors.len(), 3, "{errors:?}");
    for (error, found) in errors.iter().zip(["ship", "country", "planet, system"]) {
        assert_eq!(error.code, Code::ScopeMismatch);
        assert_eq!(
            error.arguments.last(),
            Some(&Argument::ScopeType(found.into()))
        );
    }
}

#[test]
fn pushes_advance_prev_independently_of_from() {
    let rules = Rules::load(&[(
        "test.cwt",
        r#"
        types = {
            ## push_scope = country
            type[test] = { path = game/common/test }
        }
        single_alias[effect_clause] = { alias_name[effect] = alias_match_left[effect] }
        ## scopes = country
        alias[effect:country_only] = bool
        ## push_scope = fleet
        alias[effect:each_fleet] = single_alias_right[effect_clause]
        ## replace_scopes = { fromfrom = leader }
        test = {
            ## push_scope = planet
            nested = single_alias_right[effect_clause]
        }
    "#,
    )])
    .unwrap();
    let source = r#"a: test = { nested = { each_fleet = {
        country_only = yes
        prev = { country_only = yes }
        prevprev = { country_only = yes }
        from = { country_only = yes }
        from.from = { country_only = yes }
    } } }"#;
    let errors = check("mod.pdx", source, rules.into());
    assert_eq!(errors.len(), 3, "{errors:?}");
    for (error, found) in errors.iter().zip(["fleet", "planet", "leader"]) {
        assert_eq!(error.code, Code::ScopeMismatch);
        assert_eq!(
            error.arguments.last(),
            Some(&Argument::ScopeType(found.into()))
        );
    }
}

#[test]
fn scope_only_breaks_ties_between_valid_forms() {
    let body = r#"
        ## replace_scope = { this = country }
        wrapper = {
            ## scopes = planet
            foo = { first = int }
            ## scopes = country
            foo = { second = int }
        }
    "#;
    let errors = custom(body, "wrapper = { foo = {} }");
    assert!(
        errors.iter().any(|d| d.code == Code::MissingField
            && d.arguments == [Argument::FieldName("first".into())]),
        "{errors:?}"
    );
    assert!(errors.iter().any(|d| d.code == Code::ScopeMismatch));
    let compatible = body.replace("second", "first");
    assert!(custom(&compatible, "wrapper = { foo = { first = 1 } }").is_empty());
}

#[test]
fn scope_alias_layers_apply_in_order() {
    let rules = Rules::load(&[(
        "test.cwt",
        r#"
        types = { type[test] = { path = game/common/test } }
        single_alias[trigger_clause] = { alias_name[trigger] = alias_match_left[trigger] }
        ## push_scope = planet
        single_alias[places] = single_alias_right[trigger_clause]
        ## replace_scope = { this = fleet }
        single_alias[fleets] = single_alias_right[places]
        ## scopes = planet
        alias[trigger:planet_only] = bool
        ## scopes = fleet
        alias[trigger:fleet_only] = bool
        ## push_scope = country
        test = { potential = single_alias_right[fleets] }
    "#,
    )])
    .unwrap();
    let errors = check(
        "mod.pdx",
        "a: test = { potential = { planet_only = yes prev = { fleet_only = yes } } }",
        rules.into(),
    );
    assert!(errors.is_empty(), "{errors:?}");
}

#[test]
fn scope_initial_root_and_severity_follow_rules() {
    let rules = Rules::load(&[(
        "test.cwt",
        r#"
        types = { type[test] = { path = game/common/test severity = warning } }
        single_alias[trigger_clause] = { alias_name[trigger] = alias_match_left[trigger] }
        ## scopes = planet
        alias[trigger:planet_only] = bool
        ## severity = info
        ## scopes = planet
        alias[trigger:advice] = bool
        ## replace_scopes = { this = country }
        test = {
            ## replace_scopes = { this = planet }
            potential = single_alias_right[trigger_clause]
        }
    "#,
    )])
    .unwrap();
    let errors = check(
        "mod.pdx",
        "a: test = { potential = { root = { planet_only = yes advice = yes } } }",
        rules.into(),
    );
    assert_eq!(errors.len(), 2, "{errors:?}");
    assert_eq!(errors[0].severity, Severity::Warning);
    assert_eq!(errors[1].severity, Severity::Info);
    for error in errors {
        assert_eq!(error.code, Code::ScopeMismatch);
        assert_eq!(
            error.arguments.last(),
            Some(&Argument::ScopeType("country".into()))
        );
    }
}

#[test]
fn scope_values_check_the_result_and_point_to_the_failing_link() {
    let source = r#"country_event: event = {
        id = test.1 hide_window = yes is_triggered_only = yes
        trigger = {
            is_same_species = root
            is_same_species = solar_system
            is_same_species = capital_scope.capital_scope
            is_same_species = from
        }
    }"#;
    let errors = check("mod.pdx", source, pdx_rules::bundled());
    assert_eq!(errors.len(), 2, "{errors:?}");
    for error in &errors {
        assert_eq!(error.code, Code::ScopeMismatch);
        assert_eq!(error.severity, Severity::Error);
    }
    assert_eq!(&source[errors[0].location.range.clone()], "solar_system");
    assert_eq!(
        errors[0].arguments[1..],
        [
            Argument::ExpectedForm("target_species".into()),
            Argument::ScopeType("system".into())
        ]
    );
    let second = source.rfind("capital_scope").unwrap();
    assert_eq!(
        errors[1].location.range,
        second..second + "capital_scope".len()
    );
}

#[test]
fn scope_values_accept_subscopes_and_other_valid_forms() {
    let rules = Rules::load(&[(
        "test.cwt",
        r#"
        types = { type[test] = { path = game/common/test severity = warning } }
        scopes = { ship = { is_subscope_of = carrier } carrier = {} }
        links = { owner = { input_scopes = ship output_scope = country } }
        ## push_scope = ship
        test = {
            target = scope[carrier]
            other = scope[carrier]
            either = scope[carrier]
            either = owner
            any = scope_field
            ## severity = info
            bad = scope_field
        }
    "#,
    )])
    .unwrap();
    let source = r#"a: test = { target = this other = owner either = owner any = owner bad = "owner.owner" }"#;
    let errors = check("mod.pdx", source, rules.into());
    assert_eq!(errors.len(), 2, "{errors:?}");
    assert_eq!(errors[0].severity, Severity::Warning);
    assert_eq!(errors[1].severity, Severity::Info);
    assert_eq!(
        errors[0].arguments[1],
        Argument::ExpectedForm("carrier".into())
    );
    assert_eq!(
        errors[1].location.range.start,
        source.rfind("owner").unwrap()
    );
}

#[test]
fn project_overrides_follow_subtypes_and_stay_local_to_the_named_field() {
    use pdx_analysis::scope::{ScopeSlot, override_rule};
    use pdx_rules::{RuleSource, ScopeOverride};

    let mut rules = Rules::load(&[(
        "test.cwt",
        r#"
        scopes = { country = {} planet = {} }
        types = {
            ## replace_scopes = { from = country }
            type[test] = {
                path = game/common/test
                ## replace_scopes = { from = planet }
                subtype[special] = { special = yes }
            }
        }
        ## replace_scopes = { from = planet }
        single_alias[shared] = { target = scope[country] }
        ## replace_scopes = { from = planet }
        single_alias[scalar_target] = scope[planet]
        test = {
            special = bool
            inherited = scope[country]
            subtype[special] = {
                first = single_alias_right[shared]
                second = single_alias_right[shared]
                ## replace_scopes = { from = planet }
                target = scope[planet]
                via_alias = single_alias_right[scalar_target]
                sibling = scope[country]
            }
        }
    "#,
    )])
    .unwrap();
    let source = r#"a: test = {
        special = yes
        inherited = from
        first = { target = from }
        second = { target = from }
        target = from
        via_alias = from
        sibling = from
    }"#;
    let correct = |rules: &mut Rules, path: &str, ty: &str| {
        override_rule(
            rules,
            path,
            ScopeOverride {
                slots: vec![(ScopeSlot::From(1), ty.into())],
                source: RuleSource {
                    file: "pdx.toml".into(),
                    line: 2,
                },
            },
        )
    };
    assert_eq!(correct(&mut rules, "test", "country"), Some(true));
    assert_eq!(correct(&mut rules, "test.first", "planet"), Some(false));
    assert_eq!(correct(&mut rules, "test.first", "country"), Some(true));
    for path in ["test.target", "test.via_alias"] {
        assert_eq!(correct(&mut rules, path, "country"), Some(false), "{path}");
        assert_eq!(correct(&mut rules, path, "planet"), Some(true), "{path}");
    }
    assert_eq!(correct(&mut rules, "test.first.target", "planet"), None);
    let errors = check("mod.pdx", source, rules.into());
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(errors[0].code, Code::ScopeMismatch);
    assert_eq!(
        errors[0].location.range.start,
        source.find("second = { target = from").unwrap() + "second = { target = ".len()
    );
}

#[test]
fn field_fixes_require_agreement_and_keep_tokens_separate() {
    let fixes = |body: &str, source: &str| {
        let rules = Rules::load(&[(
            "test.cwt",
            &format!(
                "types = {{ type[test] = {{ path = game/common/test }} }}\ntest = {{ {body} }}"
            ),
        )])
        .unwrap();
        let db = Database::default();
        let file = File::new(&db, "src/mod.pdx".into(), source.into());
        let project = Project::new(&db, file.path(&db).clone(), vec![file], rules.into());
        pdx_analysis::field_fixes(&db, project, file).clone()
    };
    let nested = "a: test = { option = {} }";
    for rules in [
        "option = { enabled = yes } option = { enabled = no extra = yes }",
        "option = { enabled = no extra = yes } option = { enabled = yes }",
        "option = { enabled = bool }",
        "option = { enabled = yes enabled = no }",
    ] {
        assert!(fixes(rules, nested).is_empty(), "{rules}");
    }
    assert!(fixes("enabled = yes Enabled = no", "a: test = { enablez = no }").is_empty());
    let compact = "a: test = {tier = 1}";
    let edits = fixes("enabled = yes tier = int", compact);
    let [edit] = edits.as_slice() else {
        panic!("{edits:?}")
    };
    let mut after = compact.to_owned();
    after.replace_range(edit.range.clone(), &edit.replacement);
    assert_eq!(after, "a: test = { enabled = yes tier = 1}");
}

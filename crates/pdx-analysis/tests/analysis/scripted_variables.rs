use pdx_analysis::{
    Argument::*, Code, Database, File, Project, Setter, Severity, definitions, diagnostics,
};
use pdx_rules::Rules;

const GLOBALS: &str = "common/scripted_variables/values.txt";
const TECH: &str = "common/technology/probe.txt";
const OTHER: &str = "common/technology/other.txt";

fn project(db: &Database, inputs: &[(&str, &str)], complete: bool) -> Project {
    let rules = Rules::load(&[(
        "test.cwt",
        r#"
        types = { type[technology] = { path = "game/common/technology" } }
        enums = { enum[area] = { physics society } }
        technology = {
            ## cardinality = 0..inf
            cost = int
            ## cardinality = 0..inf
            weight = float
            ## cardinality = 0..inf
            ## severity = warning
            tier = int[0..5]
            ## cardinality = 0..inf
            area = enum[area]
            ## cardinality = 0..inf
            flag = bool
            ## cardinality = 0..inf
            color = colour[rgb]
            ## cardinality = 0..inf
            choices = { int }
        }"#,
    )])
    .unwrap();
    let files = inputs
        .iter()
        .map(|&(path, source)| File::new(db, path.into(), source.into()))
        .collect();
    Project::builder("mod.pdx".into(), files, rules.into())
        .complete(complete)
        .new(db)
}

#[test]
fn local_cost_global_math_and_misspelled_tier() {
    let db = Database::default();
    let text = "# λ\n@local_cost = 2000
        tech_probe = {
            cost = @local_cost
            weight = @[ delve_success_tier_1 * 2 ]
            tier = @delve_succes_tier_1
        }";
    let p = project(
        &db,
        &[(TECH, text), (GLOBALS, "@delve_success_tier_1 = 10")],
        true,
    );
    let errors = diagnostics(&db, p);
    assert_eq!(errors.len(), 1, "{errors:?}");
    let error = &errors[0];
    assert_eq!(error.code, Code::UnknownReference);
    assert_eq!(error.severity, Severity::Error);
    assert_eq!(&text[error.location.range.clone()], "delve_succes_tier_1");
    assert_eq!(
        error.arguments,
        [
            Id("delve_succes_tier_1".into()),
            ExpectedKind("scripted_variable".into()),
            SuggestedId("delve_success_tier_1".into()),
        ]
    );
    let defs = definitions(&db, p);
    assert_eq!(defs.matched_files, 2);
    assert_eq!(defs.index.len(), 1);
}

#[test]
fn file_variables_override_globals_without_leaking_or_requiring_a_complete_project() {
    let mut db = Database::default();
    let text = "@half = 0.5 @level = 9 @field = physics @ok = yes
        tech_a = { tier = @half tier = @level area = @field flag = @ok cost = @unknown }";
    let other = "tech_b = { tier = @level cost = @half }";
    let p = project(
        &db,
        &[(TECH, text), (OTHER, other), (GLOBALS, "@level = 2")],
        false,
    );
    let errors = diagnostics(&db, p);
    assert_eq!(errors.len(), 2, "{errors:?}");
    for (error, value) in errors.iter().zip(["@half", "@level"]) {
        assert_eq!(error.code, Code::InvalidValue);
        assert_eq!(error.severity, Severity::Warning);
        assert_eq!(error.arguments, [ExpectedForm("int[0..5]".into())]);
        assert_eq!(&text[error.location.range.clone()], value);
    }
    p.set_complete(&mut db).to(true);
    let errors = diagnostics(&db, p);
    assert_eq!(errors.len(), 4, "{errors:?}");
    let missing = errors
        .iter()
        .filter(|d| d.code == Code::UnknownReference)
        .collect::<Vec<_>>();
    assert_eq!(missing.len(), 2);
    assert_eq!(
        missing[0].arguments,
        [
            Id("unknown".into()),
            ExpectedKind("scripted_variable".into())
        ]
    );
    assert_eq!(&other[missing[1].location.range.clone()], "half");
    assert_eq!(missing[1].location.path.to_str(), Some(OTHER));
}

#[test]
fn inline_math_checks_the_result_and_each_static_name() {
    let db = Database::default();
    let text = r#"@base = 4
        tech = {
            tier = @[ | -(base + 1) | % 3 + 6 / 2 ]
            tier = @[ 1 + base * 2 ]
            weight = @[base/3]
            cost = @[base/3]
            flag = @[base*2]
            weight = @\[ $VALUE$ * (bas + $MULT|1$) - missing ]
            cost = @level_$TIER$
            cost = $AMOUNT$
        }"#;
    let p = project(&db, &[(TECH, text)], true);
    let errors = diagnostics(&db, p);
    assert_eq!(errors.len(), 5, "{errors:?}");
    let spans = |code| {
        errors
            .iter()
            .filter(|d| d.code == code)
            .map(|d| &text[d.location.range.clone()])
            .collect::<Vec<_>>()
    };
    assert_eq!(
        spans(Code::InvalidValue),
        ["@[ 1 + base * 2 ]", "@[base/3]", "@[base*2]"]
    );
    assert_eq!(spans(Code::UnknownReference), ["bas", "missing"]);
    assert!(
        errors
            .iter()
            .any(|d| d.arguments.contains(&SuggestedId("base".into())))
    );
}

#[test]
fn an_expansion_uses_the_callers_variables_after_substitution() {
    let db = Database::default();
    let script = "cost = @$NAME$ weight = @[ $NAME$ * 2 ]";
    let caller = "tech = { inline_script = { script = fields NAME = local } }";
    let good = format!("@local = 5 {caller}");
    let bad = format!("@local = 0.5 {caller}");
    let p = project(
        &db,
        &[
            (TECH, &good),
            (OTHER, &bad),
            ("common/inline_scripts/fields.txt", script),
        ],
        true,
    );
    let errors = diagnostics(&db, p);
    assert_eq!(errors.len(), 1, "{errors:?}");
    let error = &errors[0];
    assert_eq!(error.code, Code::InvalidValue);
    assert_eq!(error.location.path.to_str(), Some(OTHER));
    assert_eq!(
        &bad[error.location.range.clone()],
        "inline_script = { script = fields NAME = local }"
    );
    assert_eq!(&script[error.related[0].range.clone()], "@$NAME$");
}

#[test]
fn library_forms_check_without_values_and_only_project_globals_are_exported() {
    use pdx_analysis::{Facts, VariableForm::*, facts, vanilla_scripted_variable_uses};
    let mut db = Database::default();
    let source = "@local = 2 @shadow = 1
        tech = { tier = @external tier = @half tier = @other tier = @local
                 tier = @shadow tier = @override cost = @dep cost = @shared
                 weight = @[external * 2] flag = @[half + 1] }";
    let p = project(
        &db,
        &[
            (TECH, source),
            (
                GLOBALS,
                "@override = 3 @fraction = 0.25 @word = physics @copy = @fraction @twice = @[override * 2]",
            ),
        ],
        false,
    );
    let vanilla = Facts {
        scripted_variables: [
            ("external".into(), Some(Int)),
            ("half".into(), Some(Float)),
            ("other".into(), Some(Other)),
            ("shadow".into(), Some(Float)),
            ("override".into(), Some(Float)),
            ("shared".into(), Some(Int)),
        ]
        .into(),
        ..Default::default()
    };
    let dep = Facts {
        scripted_variables: [("dep".into(), Some(Int)), ("shared".into(), Some(Int))].into(),
        ..Default::default()
    };
    p.set_dependencies(&mut db)
        .to(vec![("extra".into(), dep.into())]);
    assert!(diagnostics(&db, p).is_empty());
    p.set_vanilla(&mut db).to(Some(vanilla.into()));
    let errors = diagnostics(&db, p);
    assert_eq!(errors.len(), 3, "{errors:?}");
    assert!(errors.iter().all(|error| error.code == Code::InvalidValue));
    assert_eq!(
        errors
            .iter()
            .map(|d| &source[d.location.range.clone()])
            .collect::<Vec<_>>(),
        ["@half", "@other", "@[half + 1]"]
    );
    assert_eq!(vanilla_scripted_variable_uses(&db, p), 5);
    assert_eq!(
        facts(&db, p).scripted_variables,
        [
            ("override".into(), Some(Int)),
            ("fraction".into(), Some(Float)),
            ("word".into(), Some(Other)),
            ("copy".into(), Some(Float)),
            ("twice".into(), Some(Int)),
        ]
        .into()
    );
}

#[test]
fn conflicting_dependency_forms_do_not_depend_on_load_order() {
    use pdx_analysis::{Facts, VariableForm::*, facts};
    let mut db = Database::default();
    let p = project(
        &db,
        &[
            (TECH, "tech = { cost = @shared }"),
            (GLOBALS, "@copy = @shared"),
        ],
        true,
    );
    let library = |form| {
        std::sync::Arc::new(Facts {
            scripted_variables: [("shared".into(), Some(form))].into(),
            ..Default::default()
        })
    };
    let mut deps = vec![("one".into(), library(Int)), ("two".into(), library(Float))];
    for _ in 0..2 {
        p.set_dependencies(&mut db).to(deps.clone());
        assert!(diagnostics(&db, p).is_empty());
        assert_eq!(facts(&db, p).scripted_variables["copy"], None);
        deps.reverse();
    }
    p.set_dependencies(&mut db)
        .to(vec![("two".into(), library(Float))]);
    assert_eq!(facts(&db, p).scripted_variables["copy"], Some(Float));
    assert_eq!(diagnostics(&db, p).len(), 1);
    assert_eq!(diagnostics(&db, p)[0].code, Code::InvalidValue);
}

#[test]
fn inline_calls_can_declare_different_values_under_the_same_name() {
    let db = Database::default();
    let text = "tech = {
        inline_script = { script = levels VALUE = 2 }
        inline_script = { script = levels VALUE = 4 }
    }";
    let body = r#"@n = @[ $VALUE$ * 2 ] [[VALUE] tier = @\[ n ] ]"#;
    let p = project(
        &db,
        &[(TECH, text), ("common/inline_scripts/levels.txt", body)],
        true,
    );
    let errors = diagnostics(&db, p);
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(errors[0].code, Code::InvalidValue);
    assert_eq!(
        &text[errors[0].location.range.clone()],
        "inline_script = { script = levels VALUE = 4 }"
    );
}

#[test]
fn changing_a_global_refreshes_aliases_and_matches_a_fresh_check() {
    use pdx_analysis::{facts, resolved_references};
    let mut db = Database::default();
    let setup = |db: &Database, globals| {
        project(
            db,
            &[
                (
                    TECH,
                    "@input = 3 tech = { cost = @alias weight = @[alias + input] }",
                ),
                ("common/scripted_variables/alias.txt", "@alias = @input"),
                (GLOBALS, globals),
            ],
            true,
        )
    };
    let p = setup(&db, "@input = 1");
    let file = p.files(&db)[2];
    assert!(diagnostics(&db, p).is_empty());
    for (text, code) in [
        ("@input = 0.5", Some(Code::InvalidValue)),
        ("@renamed = 10", Some(Code::UnknownReference)),
        ("@input = @alias", None),
        ("@input = 2", None),
    ] {
        file.set_text(&mut db).to(text.into());
        let fresh = Database::default();
        let other = setup(&fresh, text);
        assert_eq!(diagnostics(&db, p), diagnostics(&fresh, other));
        assert_eq!(facts(&db, p), facts(&fresh, other));
        assert_eq!(
            resolved_references(&db, p),
            resolved_references(&fresh, other)
        );
        assert_eq!(
            diagnostics(&db, p)
                .iter()
                .map(|d| d.code)
                .collect::<Vec<_>>(),
            code.into_iter().collect::<Vec<_>>()
        );
    }
}

#[test]
fn only_variable_values_and_math_names_are_references() {
    use pdx_analysis::{ReferenceFamily, resolved_references};
    let db = Database::default();
    let source = r#"# @comment
        @base = 2 @piece = @base
        probe = {
            x = @piece
            y = @[ -base + |@piece%2| + base ]
            z = flag_@root
            list = { @base "@quoted" @prefix_$NAME$ }
        }"#;
    let p = project(&db, &[("common/untyped/no_kind.txt", source)], true);
    assert!(diagnostics(&db, p).is_empty());
    let sites = resolved_references(&db, p);
    let mut names = vec![];
    for site in sites {
        assert_eq!(site.family, ReferenceFamily::ScriptedVariable);
        assert_eq!(site.expected, "scripted_variable");
        assert_eq!(&source[site.origin.source.range], site.id);
        names.push(site.id);
    }
    assert_eq!(names, ["base", "piece", "base", "piece", "base", "base"]);
}

#[test]
fn a_variable_argument_can_finish_a_math_name_in_the_template() {
    use pdx_analysis::resolved_references;
    let db = Database::default();
    let caller = "@level = 2 @tier2 = 4 tech = { inline_script = { script = tier N = @level } }";
    let script = "tier = @[tier$N$ + 2]";
    let p = project(
        &db,
        &[(TECH, caller), ("common/inline_scripts/tier.txt", script)],
        true,
    );
    let errors = diagnostics(&db, p);
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(errors[0].code, Code::InvalidValue);
    let sites = resolved_references(&db, p);
    assert_eq!(sites.len(), 2, "{sites:?}");
    assert_eq!(sites[0].id, "level");
    assert_eq!(&script[sites[0].origin.source.range.clone()], "$N$");
    assert_eq!(sites[1].id, "tier2");
    assert_eq!(&script[sites[1].origin.source.range.clone()], "tier$N$");
}

#[test]
fn invalid_math_is_not_a_valid_numeric_form() {
    let db = Database::default();
    let text = "@word = physics tech = {
        cost = @[2 ** 3] cost = @[2 ^ 3] cost = @[1 / 0] weight = @[word + 3]
        cost = @[0.5 * 2] weight = @[1.0 / 2] cost = @[ 2 % 1 ]
    }";
    let p = project(&db, &[(TECH, text)], true);
    let errors = diagnostics(&db, p);
    assert_eq!(errors.len(), 4, "{errors:?}");
    assert!(errors.iter().all(|error| error.code == Code::InvalidValue));
}

#[test]
fn forms_apply_to_bare_values_and_colour_channels_in_incomplete_projects() {
    let db = Database::default();
    let source = "@a = 256 @b = 0.5
        tech = { color = rgb { 0 @a 1 } color = rgb { 0 @[a-1] 1 }
                 choices = { @b @[a/3] @a @unavailable } }";
    let p = project(&db, &[(TECH, source)], false);
    let errors = diagnostics(&db, p);
    assert_eq!(errors.len(), 3, "{errors:?}");
    assert!(errors.iter().all(|d| d.code == Code::InvalidValue));
    assert_eq!(
        errors
            .iter()
            .map(|d| &source[d.location.range.clone()])
            .collect::<Vec<_>>(),
        ["rgb { 0 @a 1 }", "@b", "@[a/3]"]
    );
}

#[test]
fn alternatives_do_not_duplicate_missing_names_or_treat_them_as_other_references() {
    let db = Database::default();
    let source = "@ok = yes @other = society
        probe: test = { a = @ok b = @other c = @[ trying + trying ] d = @nope }";
    let rules = Rules::load(&[(
        "rules.cwt",
        r#"
        types = { type[test] = { path = game/common/test } }
        enums = { enum[area] = { physics society } }
        test = { a = int a = bool b = enum[area] c = int c = float d = <test> }
    "#,
    )])
    .unwrap();
    let file = File::new(&db, "mod.pdx".into(), source.into());
    let p = Project::builder("mod.pdx".into(), vec![file], rules.into())
        .complete(true)
        .new(&db);
    let errors = diagnostics(&db, p);
    assert_eq!(errors.len(), 3, "{errors:?}");
    assert!(errors.iter().all(|d| d.code == Code::UnknownReference
        && d.arguments[1] == ExpectedKind("scripted_variable".into())));
    assert_eq!(
        errors
            .iter()
            .map(|d| &source[d.location.range.clone()])
            .collect::<Vec<_>>(),
        ["trying", "trying", "nope"]
    );
    assert_ne!(errors[0].location, errors[1].location);
}

#[test]
fn all_operands_are_checked_even_after_invalid_arithmetic() {
    use pdx_analysis::resolved_references;
    let db = Database::default();
    let source = "@word = physics @known = 2
        tech = { cost = @[word + absent] weight = @[1 / 0 + missing + known] }";
    let p = project(&db, &[(TECH, source)], true);
    let errors = diagnostics(&db, p);
    let missing: Vec<_> = errors
        .iter()
        .filter(|d| d.code == Code::UnknownReference)
        .map(|d| &source[d.location.range.clone()])
        .collect();
    assert_eq!(missing, ["absent", "missing"]);
    assert_eq!(
        errors
            .iter()
            .filter(|d| d.code == Code::InvalidValue)
            .count(),
        2
    );
    let uses = resolved_references(&db, p);
    assert_eq!(uses.len(), 2);
    assert_eq!(uses[1].id, "known");
}

#[test]
fn resolving_a_long_chain_does_not_hide_a_shorter_lookup() {
    let db = Database::default();
    let mut source = String::from("tech = { tier = @v0 tier = @v996 }\n");
    for i in 0..1000 {
        source.push_str(&format!("@v{i} = @v{}\n", i + 1));
    }
    source.push_str("@v1000 = 10");
    let p = project(&db, &[(TECH, &source)], true);
    let errors = diagnostics(&db, p);
    assert_eq!(errors.len(), 2, "{errors:?}");
    assert!(errors.iter().all(|d| d.code == Code::InvalidValue));
}

#[test]
fn an_invalid_cycle_has_the_same_result_from_either_end() {
    let db = Database::default();
    for fields in [
        "cost = @b",
        "weight = @a cost = @b",
        "cost = @b weight = @a",
    ] {
        let text = format!("tech = {{ {fields} }} @a = @[1 / 0 + b] @b = @a");
        let p = project(&db, &[(TECH, &text)], true);
        let errors = diagnostics(&db, p);
        assert_eq!(
            errors.len(),
            fields.matches('@').count(),
            "{fields}: {errors:?}"
        );
        assert!(errors.iter().all(|d| d.code == Code::InvalidValue));
    }
}

#[test]
fn a_conditional_declaration_is_possible_only_in_its_enclosing_block() {
    let db = Database::default();
    let text = "tech = { [[FLAG] @n = 2 @temp = 3 weight = @temp ] cost = @n cost = @temp }
                other = { cost = @n cost = @temp }";
    let p = project(&db, &[(GLOBALS, "@n = 0.5"), (TECH, text)], true);
    let errors = diagnostics(&db, p);
    assert_eq!(errors.len(), 2, "{errors:?}");
    assert!(
        errors
            .iter()
            .all(|d| d.location.range.start > text.find("other").unwrap())
    );
    assert!(errors.iter().any(|d| d.code == Code::InvalidValue));
    assert!(errors.iter().any(|d| d.code == Code::UnknownReference));
}

#[test]
fn an_unselected_region_cannot_override_an_unconditional_value() {
    let db = Database::default();
    let p = project(
        &db,
        &[
            (GLOBALS, "@n = 2"),
            (
                TECH,
                "tech = { [[FLAG] @n = 0.5 @temp = 3 weight = @temp weight = @n ] cost = @n }",
            ),
        ],
        true,
    );
    assert!(diagnostics(&db, p).is_empty(), "{:?}", diagnostics(&db, p));
}

#[test]
fn nested_declarations_cannot_leak_to_another_generated_file() {
    let db = Database::default();
    let rules = Rules::load(&[(
        "test.cwt",
        r#"
        types = {
            type[technology] = { path = "game/common/technology" }
            type[effect] = { path = "game/common/scripted_effects" }
        }
        technology = { cost = int }
        effect = { amount = int }
    "#,
    )])
    .unwrap();
    let source = "t: technology = { inline_script = local cost = @n }
                  other: effect = { amount = @n }";
    let files = [
        ("mod.pdx", source),
        ("common/inline_scripts/local.txt", "@n = 2"),
    ]
    .map(|(path, text)| File::new(&db, path.into(), text.into()));
    let p = Project::builder("mod.pdx".into(), files.to_vec(), rules.into())
        .complete(true)
        .new(&db);
    let errors = diagnostics(&db, p);
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(errors[0].code, Code::UnknownReference);
    assert_eq!(
        errors[0].arguments[1],
        ExpectedKind("scripted_variable".into())
    );
    assert_eq!(
        errors[0].location.range.start,
        source.rfind("@n").unwrap() + 1
    );
}

#[test]
fn forwarded_missing_arguments_retain_the_name_in_the_caller() {
    let db = Database::default();
    let source = r#"tech = { inline_script = { script = outer N = "@misspelled" } }"#;
    let p = project(
        &db,
        &[
            (TECH, source),
            (
                "common/inline_scripts/outer.txt",
                "inline_script = { script = inner X = $N$ }",
            ),
            ("common/inline_scripts/inner.txt", "cost = $X$"),
        ],
        true,
    );
    let errors = diagnostics(&db, p);
    assert_eq!(errors.len(), 1, "{errors:?}");
    let error = &errors[0];
    assert_eq!(error.code, Code::UnknownReference);
    assert!(
        std::iter::once(&error.location)
            .chain(&error.related)
            .any(
                |loc| loc.path.to_str() == Some(TECH) && &source[loc.range.clone()] == "misspelled"
            ),
        "{error:?}"
    );
}

#[test]
fn an_escaped_quote_does_not_shift_a_later_variable_in_an_argument() {
    let db = Database::default();
    let source = r#"tech = { inline_script = { script = body CODE = "area = \"physics\" cost = @misspelled" } }"#;
    let p = project(
        &db,
        &[(TECH, source), ("common/inline_scripts/body.txt", "$CODE$")],
        true,
    );
    let errors = diagnostics(&db, p);
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(errors[0].code, Code::UnknownReference);
    assert!(
        errors[0]
            .related
            .iter()
            .any(|location| location.path.to_str() == Some(TECH)
                && &source[location.range.clone()] == "misspelled"),
        "{errors:?}"
    );
}

#[test]
fn library_math_does_not_invent_fractional_values() {
    use pdx_analysis::{VariableForm, facts};
    let mut db = Database::default();
    let base = project(&db, &[(GLOBALS, "@base = 3")], true);
    let library = project(
        &db,
        &[(GLOBALS, "@twice = @[base * 2] @ratio = @[base / 2]")],
        false,
    );
    let consumer = project(
        &db,
        &[(TECH, "tech = { cost = @twice cost = @ratio }")],
        true,
    );
    let vanilla = facts(&db, base);
    library.set_vanilla(&mut db).to(Some(vanilla.into()));
    let library = facts(&db, library);
    assert_eq!(library.scripted_variables["twice"], Some(VariableForm::Int));
    assert_eq!(library.scripted_variables["ratio"], None);
    consumer
        .set_dependencies(&mut db)
        .to(vec![("lib".into(), library.into())]);
    assert!(
        diagnostics(&db, consumer).is_empty(),
        "{:?}",
        diagnostics(&db, consumer)
    );
}

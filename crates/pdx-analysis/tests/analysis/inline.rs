use pdx_analysis::{
    Argument, Code, Database, ExpansionFrame, File, Project, Setter, Severity, definitions,
    diagnostics,
};

const CALLER: &str = "common/technology/test.txt";
const SCRIPT: &str = "common/inline_scripts/jobs/researcher_add.txt";

fn project(db: &Database, inputs: &[(&str, &str)]) -> Project {
    let files = inputs
        .iter()
        .map(|&(path, text)| File::new(db, path.into(), text.into()))
        .collect();
    Project::new(db, "src/mod.pdx".into(), files, pdx_rules::bundled())
}

#[test]
fn nested_field_has_both_calls_and_original_script_span() {
    let db = Database::default();
    let source = "tech_probe = { planet_modifier = { inline_script = { script = outer NAME = researcher_add } } }";
    let outer = "inline_script = { script = jobs/$NAME$ AMOUNT = 0.1 }";
    let script = "planet_researchers_upkeep_mult = $AMOUNT$";
    let p = project(
        &db,
        &[
            (CALLER, source),
            ("common/inline_scripts/outer.txt", outer),
            (SCRIPT, script),
        ],
    );
    let item = &definitions(&db, p).index["technology"]["tech_probe"][0];
    let text = item.syntax().to_string();
    let field = "planet_researchers_upkeep_mult = 0.1";
    assert_eq!(text.matches(field).count(), 1);
    let start = text.find(field).unwrap();
    let origin = item.origin_at(start..start + field.len());
    assert_eq!(origin.source.path.to_str(), Some(SCRIPT));
    assert_eq!(origin.source.range, 0..script.len());
    let [ExpansionFrame::Call(first), ExpansionFrame::Call(second)] = &origin.expansion[..] else {
        panic!("{origin:?}")
    };
    assert_eq!(
        &source[first.range.clone()],
        "inline_script = { script = outer NAME = researcher_add }"
    );
    assert_eq!(second.range, 0..outer.len());
}

#[test]
fn each_caller_resumes_after_a_trailing_comment() {
    let db = Database::default();
    let source = "tech_a = { inline_script = outer tier = 1 }";
    let outer = "inline_script = jobs/researcher_add area = physics # end";
    let p = project(
        &db,
        &[
            (CALLER, source),
            ("common/inline_scripts/outer.txt", outer),
            (SCRIPT, "weight = 4 # end"),
        ],
    );
    let item = &definitions(&db, p).index["technology"]["tech_a"][0];
    let text = item.syntax().to_string();
    assert_eq!(
        text,
        "tech_a = { weight = 4 # end\n area = physics # end\n tier = 1 }"
    );
    for (key, input, path, depth) in [
        ("area", outer, "common/inline_scripts/outer.txt", 1),
        ("tier", source, CALLER, 0),
    ] {
        let start = text.find(key).unwrap();
        let origin = item.origin_at(start..start + key.len());
        assert_eq!(origin.source.path.to_str(), Some(path));
        assert_eq!(&input[origin.source.range], key);
        assert_eq!(origin.expansion.len(), depth);
    }
}

#[test]
fn root_calls_select_regions_and_insert_definitions_in_order() {
    let db = Database::default();
    let p = project(
        &db,
        &[
            (
                CALLER,
                r#"inline_script = jobs/researcher_add
tech_middle = {}
inline_script = { script = jobs/researcher_add FIELDS = "area = physics tier = 1" }"#,
            ),
            (
                SCRIPT,
                "[[FIELDS] tech_present = { $FIELDS$ } ] [[!FIELDS] tech_absent = {} ]",
            ),
        ],
    );
    let defs = definitions(&db, p);
    assert_eq!(defs.inline.definitions, 2);
    assert_eq!(defs.inline.expanded, 2);
    for (item, key) in defs
        .items
        .iter()
        .zip(["tech_absent", "tech_middle", "tech_present"])
    {
        assert_eq!(item, &defs.index["technology"][key][0]);
    }
    assert!(
        defs.items[2]
            .syntax()
            .to_string()
            .contains("area = physics tier = 1")
    );
}

#[test]
fn only_unresolved_calls_keep_required_fields_uncertain() {
    let db = Database::default();
    let source = "tech_probe = { inline_script = jobs/researcher_add }";
    for (script, count) in [
        ("area = physics", 4),
        ("inline_script = missing", 0),
        ("inline_script = $PATH$", 0),
    ] {
        let p = project(&db, &[(CALLER, source), (SCRIPT, script)]);
        let errors = diagnostics(&db, p);
        assert_eq!(errors.len(), count, "{errors:?}");
        for error in errors {
            assert_eq!(error.code, Code::MissingField);
            assert_ne!(error.arguments, [Argument::FieldName("area".into())]);
        }
    }
}

#[test]
fn repeated_script_errors_are_grouped_at_the_original_key() {
    let db = Database::default();
    let script = "[[X] ignored = yes ] area = physics tier = 1 category = { computing } cost = 3 weight = 1 bogus = yes";
    let call = "inline_script = jobs/researcher_add";
    for count in 1..=2 {
        let source = (0..count)
            .map(|i| format!("tech_{i} = {{ {call} }}\n"))
            .collect::<String>();
        let p = project(&db, &[(CALLER, &source), (SCRIPT, script)]);
        let errors = diagnostics(&db, p);
        assert_eq!(errors.len(), 1, "{errors:?}");
        let d = &errors[0];
        assert_eq!(d.code, Code::UnknownField);
        let (site, calls) = if count == 1 {
            (&d.related[0], std::slice::from_ref(&d.location))
        } else {
            (&d.location, &d.related[..])
        };
        assert_eq!(site.path.to_str(), Some(SCRIPT));
        assert_eq!(&script[site.range.clone()], "bogus");
        assert_eq!(calls.len(), count);
        for location in calls {
            assert_eq!(&source[location.range.clone()], call);
        }
    }
}

#[test]
fn cycle_stops_at_limit_and_unused_templates_are_not_checked() {
    let db = Database::default();
    let call = "inline_script = jobs/researcher_add";
    let p = project(
        &db,
        &[
            (CALLER, call),
            (SCRIPT, call),
            ("common/inline_scripts/unused.txt", "x ="),
        ],
    );
    let stats = &definitions(&db, p).inline;
    assert_eq!(stats.expanded, 896);
    assert_eq!(stats.depth_limit, 1);
    assert_eq!(stats.work_limit, 0);
    let [error] = &diagnostics(&db, p)[..] else {
        panic!("expected one nesting limit error");
    };
    assert_eq!(error.code, Code::NestingLimit);
    assert_eq!(error.location.path.to_str(), Some(CALLER));
    assert_eq!(error.location.range, 0..call.len());
    assert_eq!(error.related.len(), 1);
    assert_eq!(error.related[0].path.to_str(), Some(SCRIPT));
    assert_eq!(error.related[0].range, 0..call.len());
}

#[test]
fn a_cycle_that_adds_blocks_keeps_the_next_definition() {
    let db = Database::default();
    let p = project(
        &db,
        &[
            (
                CALLER,
                "inline_script = jobs/researcher_add\ntech_after = {}",
            ),
            (SCRIPT, "wrapper = { nested = { inline_script = other } }"),
            (
                "common/inline_scripts/other.txt",
                "wrapper = { inline_script = jobs/researcher_add }",
            ),
        ],
    );
    let defs = definitions(&db, p);
    assert_eq!(defs.inline.expanded, 512);
    assert_eq!(defs.inline.depth_limit, 1);
    assert_eq!(defs.diagnostics.len(), 1);
    assert_eq!(defs.diagnostics[0].code, Code::NestingLimit);
    assert!(defs.index["technology"].contains_key("tech_after"));
}

#[test]
fn nesting_counts_blocks_in_the_final_text() {
    let db = Database::default();
    let open = "wrapper = { ".repeat(200);
    let close = "} ".repeat(200);
    // The parser can report the token after the opening brace as the cause
    // of a fatal parse. The shallow parse can recover that same token.
    for token in ["", "!"] {
        let script = format!("wrapper = {{ {token} inline_script = jobs/researcher_add }}");
        let p = project(
            &db,
            &[
                (
                    CALLER,
                    "inline_script = open inline_script = jobs/researcher_add inline_script = close tech_after = {}",
                ),
                ("common/inline_scripts/open.txt", &open),
                ("common/inline_scripts/close.txt", &close),
                (SCRIPT, &script),
            ],
        );
        let defs = definitions(&db, p);
        assert!(
            defs.index["technology"].contains_key("tech_after"),
            "{token}"
        );
        assert_eq!(defs.inline.expanded, 512 + 2);
        assert_eq!(defs.inline.depth_limit, 1);
        assert_eq!(
            defs.diagnostics
                .iter()
                .filter(|d| d.code == Code::NestingLimit)
                .count(),
            1
        );
    }
}

#[test]
fn a_replaced_argument_block_does_not_use_up_the_parsers_depth() {
    let db = Database::default();
    let wrappers = pdxscript::MAX_NESTING_DEPTH - 1;
    let source = format!(
        "{}inline_script = outer{}",
        "wrapper = { ".repeat(wrappers),
        " }".repeat(wrappers)
    );
    let p = project(
        &db,
        &[
            (CALLER, &source),
            (
                "common/inline_scripts/outer.txt",
                "wrapper = { inline_script = { script = jobs/researcher_add } }",
            ),
            (SCRIPT, "x = yes"),
        ],
    );
    let defs = definitions(&db, p);
    assert_eq!(defs.inline.expanded, 2);
    assert!(defs.diagnostics.is_empty());
}

#[test]
fn editing_one_script_refreshes_both_callers() {
    let setup = |db: &Database, script: &str| {
        project(
            db,
            &[
                (CALLER, "tech_a = { inline_script = jobs/researcher_add }"),
                (
                    "common/technology/b.txt",
                    "tech_b = { inline_script = jobs/researcher_add }",
                ),
                (SCRIPT, script),
            ],
        )
    };
    let mut db = Database::default();
    let p = setup(&db, "");
    let script = p.files(&db)[2];
    for text in ["area = physics", "bogus = yes", "area = society", ""] {
        script.set_text(&mut db).to(text.into());
        let fresh = Database::default();
        let expected = setup(&fresh, text);
        assert_eq!(definitions(&db, p), definitions(&fresh, expected));
        assert_eq!(diagnostics(&db, p), diagnostics(&fresh, expected));
    }
}

#[test]
fn adjacent_calls_keep_distinct_sites_and_embedded_quotes() {
    let db = Database::default();
    let call = r#"inline_script = { script = jobs/researcher_add FIELDS = "area = \"physics\"" }"#;
    let source = format!("tech_a = {{ {call} {call} }}");
    let p = project(
        &db,
        &[
            (CALLER, &source),
            (SCRIPT, "[[FIELDS] $FIELDS$ cost = @[ 2 * 3 ] ]"),
        ],
    );
    let defs = definitions(&db, p);
    assert_eq!(defs.inline.distinct_sites, 2);
    let text = defs.items[0].syntax().to_string();
    assert_eq!(
        text.matches(r#"area = "physics" cost = @[ 2 * 3 ]"#)
            .count(),
        2,
        "{text}"
    );
    assert!(!text.contains("] ]"));
}

#[test]
fn invalid_calls_remain_visible_to_field_checks() {
    let db = Database::default();
    let source = "tech_probe = {
        inline_script > jobs/researcher_add
        inline_script = { script = jobs/researcher_add script = jobs/researcher_add inline_script = jobs/researcher_add }
    }";
    let p = project(&db, &[(CALLER, source), (SCRIPT, "area = physics")]);
    let defs = definitions(&db, p);
    assert_eq!(defs.inline.invalid_call, 2);
    assert_eq!(defs.inline.expanded, 0);
    assert!(
        defs.items[0]
            .syntax()
            .to_string()
            .contains("inline_script >")
    );
}

#[test]
fn branching_cycle_cannot_exhaust_the_next_calls_budget() {
    let db = Database::default();
    let call = "inline_script = jobs/researcher_add\n";
    let source = format!("{call}inline_script = ok");
    let p = project(
        &db,
        &[
            (CALLER, &source),
            (SCRIPT, &call.repeat(3)),
            ("common/inline_scripts/ok.txt", "tech_after = {}"),
        ],
    );
    let defs = definitions(&db, p);
    assert_eq!(defs.inline.expanded, 4096 + 1);
    assert!(defs.inline.work_limit > 0);
    assert!(defs.index["technology"].contains_key("tech_after"));
}

// Stellaris 4.6 evaluates an unquoted math or variable argument first.
#[test]
fn math_arguments_are_evaluated_before_substitution() {
    let db = Database::default();
    let cases = [
        ("n = 2", "cost = @[ $n$ * 3 ]", "cost = @[ 2 * 3 ]"),
        ("n = @[ 1 + 1 ]", "cost = @[ $n$ * 3 ]", "cost = @[ 2 * 3 ]"),
        ("n = @[ 1 + 1 ]", "cost = $n$", "cost = 2"),
        (
            "n = @[ 1 + @rate ]",
            "cost = @[ $n$ * 3 ]",
            "cost = @[ ( 1 + @rate ) * 3 ]",
        ),
        ("n = @[ 1 + @rate ]", "cost = $n$", "cost = @[ 1 + @rate ]"),
        (
            "n = @[ 1 / 2 ]",
            "cost = value:x|A|$n$|",
            "cost = value:x|A|0.5|",
        ),
        (
            "n = @[ @rate ]",
            "cost = value:x|A|$n$|",
            "cost = value:x|A|$n$|",
        ),
        (
            "n = @[ 1 + 1 ]",
            "inline_script = { script = inner m = @[ $n$ + 1 ] }",
            "inner = 3",
        ),
        (
            "n = @[ (1*1)/(1*1+1) + 0.5 ]",
            "inline_script = { script = case_$n$ }",
            "found = one",
        ),
        (
            "n = @mode",
            "triggered_$n$_modifier = {}",
            "triggered_$n$_modifier",
        ),
        ("n = @mode", "cost = $n$", "cost = @mode"),
        // Quoted text is pasted unchanged.
        ("n = \"@[ 1 + 1 ]\"", "cost = $n$", "cost = @[ 1 + 1 ]"),
    ];
    for (argument, body, expected) in cases {
        let caller = format!("tech_a = {{ inline_script = {{ script = outer {argument} }} }}");
        let p = project(
            &db,
            &[
                (CALLER, &caller),
                ("common/inline_scripts/outer.txt", body),
                ("common/inline_scripts/inner.txt", "inner = $m$"),
                ("common/inline_scripts/case_1.txt", "found = one"),
            ],
        );
        let definitions = definitions(&db, p);
        let text = definitions.index["technology"]["tech_a"][0]
            .syntax()
            .to_string();
        assert!(text.contains(expected), "{argument} | {body} | {text}");
        assert!(definitions.diagnostics.is_empty(), "{argument} | {body}");
    }
}

// Stellaris 4.6.2 evaluates escaped math only in a call that a script template
// makes itself.
#[test]
fn escaped_math_is_evaluated_only_in_script_templates() {
    let db = Database::default();
    let expand = |path: &str, outer: &str| {
        let caller = r"a = { inline_script = { script = outer n = @\[ 1 + 1 ] } }";
        let p = project(
            &db,
            &[
                (path, caller),
                ("common/inline_scripts/outer.txt", outer),
                ("common/inline_scripts/inner.txt", "cost = @[ $m$ * 3 ]"),
            ],
        );
        definitions(&db, p)
            .index
            .values()
            .flat_map(|ids| &ids["a"])
            .map(|item| item.syntax().to_string())
            .next()
            .unwrap()
    };
    let body = "cost = @[ $n$ * 3 ]";
    for path in [
        "common/scripted_effects/a.txt",
        "common/scripted_triggers/a.txt",
        "common/script_values/a.txt",
    ] {
        assert!(expand(path, body).contains("cost = @[ 2 * 3 ]"), "{path}");
        let nested = expand(
            path,
            r"inline_script = { script = inner m = @\[ $n$ + 1 ] }",
        );
        assert!(!nested.contains("cost = @[ 3 * 3 ]"), "{path}: {nested}");
        assert!(nested.contains(r"@\["), "{path}: {nested}");
    }
    let text = expand("common/technology/a.txt", body);
    assert!(text.contains(r"cost = @[ @\[ 1 + 1 ] * 3 ]"), "{text}");
}

#[test]
fn escaped_math_uses_the_enclosing_declaration_in_a_mixed_module() {
    let db = Database::default();
    let source = r"
        grant: scripted_effect = {
            inline_script = { script = use_value n = @\[ 1 + 1 ] }
            inline_script = nested
        }
        tech: technology = { inline_script = { script = use_value n = @\[ 1 + 1 ] } }
    ";
    let p = project(
        &db,
        &[
            ("src/mod.pdx", source),
            ("common/inline_scripts/use_value.txt", "cost = $n$"),
            (
                "common/inline_scripts/nested.txt",
                r"inline_script = { script = use_value n = @\[ 2 + 1 ] }",
            ),
        ],
    );
    let index = &definitions(&db, p).index;
    let effect = index["scripted_effect"]["grant"][0].syntax().to_string();
    assert!(effect.contains("cost = 2"), "{effect}");
    assert!(effect.contains(r"cost = @\[ 2 + 1 ]"), "{effect}");
    let tech = index["technology"]["tech"][0].syntax().to_string();
    assert!(tech.contains(r"cost = @\[ 1 + 1 ]"), "{tech}");
}

#[test]
fn a_name_in_a_math_argument_keeps_its_source() {
    let mut db = Database::default();
    for (path, argument) in [
        (CALLER, "@[ 1 + @missing ]"),
        ("common/scripted_effects/a.txt", r"@\[ 1 + @missing ]"),
    ] {
        let caller = format!("tech_a = {{ inline_script = {{ script = outer n = {argument} }} }}");
        let p = project(
            &db,
            &[
                (path, &caller),
                ("common/inline_scripts/outer.txt", "cost = @[ $n$ * 3 ]"),
            ],
        );
        p.set_complete(&mut db).to(true);
        let error = diagnostics(&db, p)
            .iter()
            .find(|d| d.arguments.contains(&Argument::Id("missing".into())))
            .unwrap();
        let places: Vec<_> = std::iter::once(&error.location)
            .chain(&error.related)
            .filter(|l| l.path.to_str() == Some(path))
            .map(|l| &caller[l.range.clone()])
            .collect();
        assert!(places.contains(&"missing"), "{error:?}");
    }
}

#[test]
fn a_counted_loop_preserves_the_call_chain_at_the_depth_limit() {
    let db = Database::default();
    // An initial pick, 447 pairs of step and pick, then the last script.
    let caller = "inline_script = { script = pick v = 1 n = 447 }";
    // The result is 1 for any positive count and 0 for 0.
    let step = "tech_$n$ = {} inline_script = { script = pick v = @[ ($n$ - 1) / ($n$ - 1 + 0.001) + 0.1 - (($n$ - 1) / ($n$ - 1 + 0.001) + 0.1) % 1 ] n = @[ $n$ - 1 ] }";
    let pick = "inline_script = { script = case_$v$ n = $n$ }";
    let last = "tech_end = {}";
    let p = project(
        &db,
        &[
            (CALLER, caller),
            ("common/inline_scripts/pick.txt", pick),
            ("common/inline_scripts/case_1.txt", step),
            ("common/inline_scripts/case_0.txt", last),
        ],
    );
    let definitions = definitions(&db, p);
    assert_eq!(definitions.inline.expanded, 896);
    assert_eq!(definitions.inline.depth_limit, 0);
    let techs = &definitions.index["technology"];
    assert_eq!(techs.len(), 448);
    let origin = techs["tech_end"][0].origin_at(0..last.len());
    assert_eq!(
        origin.source.path.to_str(),
        Some("common/inline_scripts/case_0.txt")
    );
    assert_eq!(origin.source.range, 0..last.len());
    assert_eq!(origin.expansion.len(), 896);
    for (i, frame) in origin.expansion.iter().enumerate() {
        let ExpansionFrame::Call(call) = frame else {
            panic!("expected an inline call");
        };
        let (path, range) = match i {
            0 => (CALLER, 0..caller.len()),
            i if i % 2 == 0 => (
                "common/inline_scripts/case_1.txt",
                step.find("inline_script").unwrap()..step.len(),
            ),
            _ => ("common/inline_scripts/pick.txt", 0..pick.len()),
        };
        assert_eq!(call.path.to_str(), Some(path));
        assert_eq!(call.range, range);
    }
}

#[test]
fn a_second_copy_of_a_field_from_another_file_gives_a_warning() {
    use Severity::{Error, Info, Warning};
    let rules: std::sync::Arc<pdx_rules::Rules> = pdx_rules::Rules::load(&[(
        "test.cwt",
        "types = { type[test] = { path = common/test } }
        test = {
            ## cardinality = 0..1
            icon = scalar
            ## cardinality = 0..1
            block = { n = int }
            ## cardinality = 0..2
            twice = scalar
            ## severity = info
            ## cardinality = 0..1
            quiet = scalar
        }",
    )])
    .unwrap()
    .into();
    const FIRST: &str = "common/inline_scripts/first.txt";
    const SECOND: &str = "common/inline_scripts/second.txt";
    const MOD: &str = "common/test/test.txt";
    let first = "icon = a block = { n = 1 } twice = a quiet = a";
    let second = "icon = z";

    // The severity, and the file and text of the earlier copy that it points to.
    for (body, expected) in [
        ("inline_script = first", vec![]),
        ("inline_script = first twice = b", vec![]),
        ("icon = b icon = c", vec![(Error, MOD, "icon")]),
        (
            "inline_script = first icon = b",
            vec![(Warning, FIRST, "icon")],
        ),
        (
            "icon = b inline_script = second",
            vec![(Warning, MOD, "icon")],
        ),
        (
            "inline_script = first block = { n = 2 }",
            vec![(Warning, FIRST, "block")],
        ),
        (
            "inline_script = first inline_script = second",
            vec![(Warning, FIRST, "icon")],
        ),
        (
            "inline_script = first inline_script = second icon = b",
            vec![(Warning, FIRST, "icon"), (Warning, SECOND, "icon")],
        ),
        (
            "inline_script = second inline_script = second",
            vec![(Error, SECOND, "icon")],
        ),
        (
            "inline_script = first icon = b icon = c",
            vec![(Warning, FIRST, "icon"), (Error, FIRST, "icon")],
        ),
        (
            "inline_script = first twice = b twice = c",
            vec![(Error, FIRST, "twice")],
        ),
        (
            "inline_script = first quiet = b",
            vec![(Info, FIRST, "quiet")],
        ),
    ] {
        let db = Database::default();
        let source = format!("x = {{ {body} }}");
        let files = [(MOD, source.as_str()), (FIRST, first), (SECOND, second)];
        let inputs = files
            .iter()
            .map(|&(path, text)| File::new(&db, path.into(), text.into()))
            .collect();
        let p = Project::new(&db, "src/mod.pdx".into(), inputs, rules.clone());
        let found: Vec<_> = diagnostics(&db, p)
            .iter()
            .map(|d| {
                assert_eq!(d.code, Code::DuplicateField, "{body}: {d:?}");
                let copy = d.related.last().unwrap();
                let (path, text) = files
                    .iter()
                    .find(|(path, _)| copy.path.to_str() == Some(path))
                    .unwrap();
                (d.severity, *path, &text[copy.range.clone()])
            })
            .collect();
        assert_eq!(found, expected, "{body}");
    }
}

#[test]
fn inline_scope_errors_keep_the_supplying_rule_for_each_call() {
    let db = Database::default();
    let source = r#"country_event = {
        id = test.1 is_triggered_only = yes hide_window = yes
        immediate = {
            inline_script = jobs/researcher_add
            capital_scope = { owner = { inline_script = jobs/researcher_add } }
        }
    }"#;
    let p = project(
        &db,
        &[
            ("events/test.txt", source),
            (SCRIPT, "set_planet_flag = test"),
        ],
    );
    let errors = diagnostics(&db, p);
    assert_eq!(errors.len(), 2, "{errors:?}");
    assert!(errors.iter().all(|d| d.code == Code::ScopeMismatch));
    assert_ne!(errors[0].scope_source, errors[1].scope_source);
}

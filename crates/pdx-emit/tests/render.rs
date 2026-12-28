use std::path::Path;

use pdx_analysis::{Database, File, Project, checked_mod, definitions, diagnostics};
use pdx_emit::{RenderedMod, render};
use pdxscript::script::{
    Mode, parse_syntax,
    syntax::{Kind, SyntaxNode},
};

fn project(db: &Database, source: &str) -> Project {
    let path = Path::new("src/mod.pdx");
    let file = File::new(db, path.into(), source.into());
    Project::new(db, path.into(), vec![file], pdx_rules::bundled())
}

// Compare all native tokens, including operators, delimiters and literal spellings.
fn tokens(node: SyntaxNode) -> Vec<(Kind, String)> {
    use Kind::*;
    node.descendants_with_tokens()
        .filter_map(|element| element.into_token())
        .filter(|token| {
            !matches!(
                token.kind(),
                Whitespace | Comment | Semicolon | Colon | Name
            )
        })
        .map(|token| (token.kind(), token.text().to_owned()))
        .collect()
}

fn round_trip(source: &str) -> RenderedMod {
    let db = Database::default();
    let project = project(&db, source);
    round_trip_project(&db, project)
}

fn round_trip_project(db: &Database, project: Project) -> RenderedMod {
    assert!(
        diagnostics(db, project).is_empty(),
        "{:?}",
        diagnostics(db, project)
    );
    let rendered = render(checked_mod(db, project).unwrap());
    let plan = &definitions(db, project).output;
    assert_eq!(rendered.files.len(), plan.len());
    for (path, items) in plan {
        let text = str::from_utf8(&rendered.files[path]).unwrap();
        assert!(!text.contains('\r'));
        let parsed = parse_syntax(text, Mode::Plain);
        assert!(
            parsed.error().is_none() && parsed.diagnostics().is_empty(),
            "{text}"
        );
        assert_eq!(
            parsed.root().items().map(tokens).collect::<Vec<_>>(),
            items
                .iter()
                .map(|item| tokens(item.syntax()))
                .collect::<Vec<_>>()
        );
    }
    rendered
}

#[test]
fn technology_matches_golden_bytes() {
    let result = round_trip(
        "tech_resonance: technology = { area = physics tier = 1 category = { computing } cost = 2000 weight = 10 }",
    );
    assert_eq!(
        result.files[Path::new("common/technology/mod.txt")],
        include_bytes!("fixtures/mod.txt")
    );
}

#[test]
fn preserves_order_and_native_values_across_files() {
    let result = round_trip(concat!(
        "z: technology = { # omit\r\n area = physics tier = 1 category = { computing } weight = 1 cost = 10; potential = { num_pops >= +0.10 x = \"# keep\" } }\r\n",
        "country_event: event = { id = test.1 is_triggered_only = yes hide_window = yes immediate = { color = rgb { 1 2 3 } } }\n",
        "a: technology = { [[FLAG] enabled = yes ] potential = {} }",
    ));
    assert_eq!(result.files.len(), 2);
    let text = str::from_utf8(&result.files[Path::new("common/technology/mod.txt")]).unwrap();
    assert!(!text.contains("omit"));
    assert!(
        text.contains(
            "    potential = {\n        num_pops >= +0.10\n        x = \"# keep\"\n    }\n"
        )
    );
}

#[test]
fn warnings_render_as_repaired_plain_script() {
    let db = Database::default();
    let project = project(
        &db,
        "x: technology = { area = physics tier = 1 category = { computing } cost = 2000 weight = 10 potential { cost = 1 }",
    );
    assert!(!diagnostics(&db, project).is_empty());
    let result = render(checked_mod(&db, project).unwrap());
    assert_eq!(
        result.files[Path::new("common/technology/mod.txt")],
        b"x = {\n    area = physics\n    tier = 1\n    category = {\n        computing\n    }\n    cost = 2000\n    weight = 10\n    potential = {\n        cost = 1\n    }\n}\n"
    );
}

#[test]
fn native_variables_stay_in_each_generated_file() {
    let result = round_trip(
        "@n = 2
         probe: technology = { area = physics tier = 1 category = { computing } cost = @n weight = @[ n * 2 ] }
         effect: scripted_effect = { add_influence = @n }",
    );
    assert_eq!(result.files.len(), 2);
    for bytes in result.files.values() {
        let text = str::from_utf8(bytes).unwrap();
        assert!(text.starts_with("@n = 2\n"), "{text}");
        assert_eq!(text.matches("@n").count(), 2);
    }
}

#[test]
fn a_child_cannot_change_its_parents_local_cost() {
    let db = Database::default();
    let tech = |id| {
        format!(
            "{id}: technology = {{ area = physics tier = 1 category = {{ computing }} cost = @cost weight = 10 }}"
        )
    };
    let parent = format!(
        "@cost = 100\n{}\nmodule = echo\n{}",
        tech("before"),
        tech("after")
    );
    let child = format!("@cost = 200\n{}", tech("child"));
    let files = vec![
        File::new(&db, "src/mod.pdx".into(), "module = story".into()),
        File::new(&db, "src/story.pdx".into(), parent.into()),
        File::new(&db, "src/story/echo.pdx".into(), child.into()),
    ];
    let p = Project::new(&db, "src/mod.pdx".into(), files, pdx_rules::bundled());
    let rendered = render(checked_mod(&db, p).unwrap());
    let output = str::from_utf8(&rendered.files[Path::new("common/technology/story.txt")]).unwrap();
    let declarations = output
        .lines()
        .filter(|line| line.starts_with('@') || line.ends_with(" = {") && !line.starts_with(' '))
        .collect::<Vec<_>>();
    assert_eq!(
        declarations,
        [
            "@cost = 100",
            "before = {",
            "@cost = 200",
            "child = {",
            "@cost = 100",
            "after = {"
        ]
    );
}

fn module_costs(parent: &str, child: &str) -> String {
    let db = Database::default();
    let tech = |id| {
        format!(
            "{id}: technology = {{ area = physics tier = 1 category = {{ computing }} cost = @cost weight = 10 }}"
        )
    };
    let files = vec![
        File::new(
            &db,
            "common/scripted_variables/global.txt".into(),
            "@cost = 100".into(),
        ),
        File::new(
            &db,
            "common/inline_scripts/local.txt".into(),
            "@cost = 200".into(),
        ),
        File::new(&db, "src/mod.pdx".into(), "module = story".into()),
        File::new(
            &db,
            "src/story.pdx".into(),
            format!("{parent}\nmodule = echo\n{}", tech("after")).into(),
        ),
        File::new(
            &db,
            "src/story/echo.pdx".into(),
            format!("{child}\n{}", tech("child")).into(),
        ),
    ];
    let p = Project::new(&db, "src/mod.pdx".into(), files, pdx_rules::bundled());
    let rendered = render(checked_mod(&db, p).unwrap());
    String::from_utf8(rendered.files[Path::new("common/technology/story.txt")].clone()).unwrap()
}

#[test]
fn a_child_cannot_shadow_the_global_cost_in_its_parent() {
    let text = module_costs("", "@cost = 200");
    assert!(text.contains("@cost = 100\nafter = {"), "{text}");
}

#[test]
fn an_inline_assignment_shadows_the_parent_only_until_the_child_ends() {
    let text = module_costs("@cost = 150", "inline_script = local");
    assert_eq!(text.matches("inline_script = local").count(), 1);
    assert!(text.contains("@cost = 150\nafter = {"), "{text}");
}

#[test]
fn restoring_a_parent_assignment_does_not_repeat_its_inline_call() {
    let text = module_costs("inline_script = local", "@cost = 300");
    assert_eq!(text.matches("inline_script = local").count(), 1);
    assert!(text.contains("@cost = 200\nafter = {"), "{text}");
}

#[test]
fn module_names_change_paths_without_changing_game_ids() {
    let db = Database::default();
    for (entry, module, entry_name, module_name) in [
        ("", "", "galaxy", "resonance"),
        (
            "output_name = start.v1",
            "output_name = zz_resonance",
            "start.v1",
            "zz_resonance",
        ),
    ] {
        let child = File::new(
            &db,
            "src/resonance/events.pdx".into(),
            "country_event = { id = resonance.2 is_triggered_only = yes hide_window = yes }".into(),
        );
        let files = vec![
            child,
            File::new(&db, "src/resonance/technologies.pdx".into(),
                "tech_resonance: technology = { area = physics tier = 1 category = { computing } cost = 2000 weight = 10 }".into()),
            File::new(&db, "src/resonance.pdx".into(), format!(
                "country_event = {{ id = resonance.1 is_triggered_only = yes hide_window = yes }}
                 module = events
                 module = technologies
                 namespace = resonance
                 {module}"
            ).into()),
            File::new(&db, "src/galaxy.pdx".into(), format!(
                "module = resonance
                 country_event = {{ id = galaxy.1 is_triggered_only = yes hide_window = yes }}
                 {entry}"
            ).into()),
        ];
        let p = Project::new(&db, "src/galaxy.pdx".into(), files, pdx_rules::bundled());
        let rendered = round_trip_project(&db, p);
        assert_eq!(rendered.files.len(), 3);
        for (path, expected) in [
            (
                format!("events/{entry_name}.txt"),
                include_bytes!("fixtures/galaxy.txt").as_slice(),
            ),
            (
                format!("events/{module_name}.txt"),
                include_bytes!("fixtures/resonance.txt").as_slice(),
            ),
            (
                format!("common/technology/{module_name}.txt"),
                include_bytes!("fixtures/mod.txt").as_slice(),
            ),
        ] {
            assert_eq!(rendered.files[Path::new(&path)], expected, "{path}");
        }
        assert_eq!(
            pdx_analysis::localization_output_path(&db, p, child, "l_english").unwrap(),
            Path::new(&format!("localisation/english/{module_name}_l_english.yml"))
        );
    }
}

#[test]
fn each_destination_gets_its_local_variables_and_their_dependencies() {
    let db = Database::default();
    let files = vec![
        File::new(&db, "src/mod.pdx".into(), "module = story".into()),
        File::new(&db, "src/story.pdx".into(), "
            @cost = 2000
            @weight = @[ cost * 2 ]
            @unused = 10
            tech: technology = { area = physics tier = 1 category = { computing } cost = @cost weight = @weight }
            country_event = { id = story.1 is_triggered_only = yes hide_window = yes immediate = { add_influence = @cost } }".into()),
    ];
    let p = Project::new(&db, "src/mod.pdx".into(), files, pdx_rules::bundled());
    let rendered = round_trip_project(&db, p);
    let tech = &rendered.files[Path::new("common/technology/story.txt")];
    let events = &rendered.files[Path::new("events/story.txt")];
    assert!(tech.starts_with(b"@cost = 2000\n@weight = @[ cost * 2 ]\ntech = {"));
    assert!(events.starts_with(b"@cost = 2000\ncountry_event = {"));
}

#[test]
fn quoted_script_arguments_keep_the_callers_local_variables() {
    let rendered = round_trip(
        r#"
        @good = yes
        country_event = {
            id = story.1 is_triggered_only = yes hide_window = yes
            trigger = { check_it = { CONDITION = "is_ai = @good" } }
        }"#,
    );
    assert!(rendered.files[Path::new("events/mod.txt")].starts_with(b"@good = yes\n"));
}

#[test]
fn reassignments_keep_dependent_initializers_after_the_binding_they_read() {
    let rendered = round_trip(
        "
        @cost = 1
        first: scripted_effect = { add_influence = @cost }
        @cost = 2
        @copy = @cost
        second: scripted_effect = { add_influence = @copy }
    ",
    );
    let text =
        str::from_utf8(&rendered.files[Path::new("common/scripted_effects/mod.txt")]).unwrap();
    assert!(
        text.contains("@cost = 2\n@copy = @cost\nsecond = {"),
        "{text}"
    );
}

#[test]
fn an_inline_namespace_call_precedes_the_owning_modules_events() {
    let db = Database::default();
    let files = vec![
        File::new(&db, "src/mod.pdx".into(), "module = story".into()),
        File::new(
            &db,
            "src/story.pdx".into(),
            "country_event = { id = story.1 is_triggered_only = yes hide_window = yes }
             inline_script = declare"
                .into(),
        ),
        File::new(
            &db,
            "common/inline_scripts/declare.txt".into(),
            "namespace = story".into(),
        ),
    ];
    let p = Project::new(&db, "src/mod.pdx".into(), files, pdx_rules::bundled());
    let rendered = round_trip_project(&db, p);
    assert!(
        rendered.files[Path::new("events/story.txt")]
            .starts_with(b"inline_script = declare\ncountry_event")
    );
}

#[test]
fn native_math_keeps_the_constructed_name_and_its_suffix() {
    let rendered = round_trip(
        "
        @level = 2
        @tier2 = 4
        probe: scripted_effect = { add_influence = @[ tier@level ] }
    ",
    );
    let text = &rendered.files[Path::new("common/scripted_effects/mod.txt")];
    assert!(text.starts_with(b"@level = 2\n@tier2 = 4\nprobe = {"));
}

#[test]
fn a_local_reassignment_stays_after_an_inline_call_that_writes_two_names() {
    let db = Database::default();
    let files = vec![
        File::new(
            &db,
            "src/mod.pdx".into(),
            "@a = 1
             inline_script = assign
             @b = 4
             probe: scripted_effect = { add_influence = @b }"
                .into(),
        ),
        File::new(
            &db,
            "common/inline_scripts/assign.txt".into(),
            "@a = 2 @b = 3".into(),
        ),
    ];
    let p = Project::new(&db, "src/mod.pdx".into(), files, pdx_rules::bundled());
    let rendered = round_trip_project(&db, p);
    assert!(
        rendered.files[Path::new("common/scripted_effects/mod.txt")]
            .starts_with(b"@a = 1\ninline_script = assign\n@b = 4\n")
    );
}

#[test]
fn an_inline_namespace_with_other_effects_stays_between_its_consumers() {
    let db = Database::default();
    let source = "
        @n = 1
        country_event = { id = story.1 hide_window = yes is_triggered_only = yes immediate = { add_influence = @n } }
        inline_script = declare
        country_event = { id = story.2 hide_window = yes is_triggered_only = yes immediate = { add_influence = @n } }
    ";
    for script in [
        "namespace = story\n@n = 2",
        "@n = 2\nnamespace = story",
        "namespace = story\ncountry_event = { id = story.3 hide_window = yes is_triggered_only = yes }",
    ] {
        let files = vec![
            File::new(&db, "src/mod.pdx".into(), source.into()),
            File::new(
                &db,
                "common/inline_scripts/declare.txt".into(),
                script.into(),
            ),
        ];
        let p = Project::new(&db, "src/mod.pdx".into(), files, pdx_rules::bundled());
        let rendered = round_trip_project(&db, p);
        let text = str::from_utf8(&rendered.files[Path::new("events/mod.txt")]).unwrap();
        let sequence = text
            .lines()
            .map(str::trim)
            .filter(|line| {
                line.starts_with("@n =")
                    || line.starts_with("id =")
                    || line.starts_with("inline_script =")
            })
            .collect::<Vec<_>>();
        assert_eq!(
            sequence,
            [
                "@n = 1",
                "id = story.1",
                "inline_script = declare",
                "id = story.2"
            ],
            "{script}"
        );
    }
}

#[test]
fn flag_declarations_emit_no_script() {
    let declaration = "country_flag = echo_heard";
    assert!(round_trip(declaration).files.is_empty());
    let script = "listen: scripted_trigger = { has_country_flag = echo_heard }";
    assert_eq!(
        round_trip(&format!("{declaration}\n{script}")).files,
        round_trip(script).files
    );
}

#[test]
fn event_scope_declarations_leave_native_scope_links_unchanged() {
    let db = Database::default();
    let source = r#"
        ship_event = {
            id = probe.1
            from = system
            fromfrom = country
            is_triggered_only = yes
            hide_window = yes
            trigger = { from = { is_inside_nebula = yes } }
            immediate = { fromfrom = { set_country_flag = seen } }
        }
    "#;
    let p = project(&db, source);
    assert!(diagnostics(&db, p).is_empty(), "{:?}", diagnostics(&db, p));
    let result = render(checked_mod(&db, p).unwrap());
    let native = source
        .replace("from = system", "")
        .replace("fromfrom = country", "");
    assert_eq!(result.files, round_trip(&native).files);
}

#[test]
fn module_hooks_and_events_have_separate_native_files() {
    let db = Database::default();
    let p = project(
        &db,
        r#"
        ship_event = { id = resonance.1 from = system is_triggered_only = yes hide_window = yes }
        on_entering_system = { events = { resonance.1 } }
        resonance_signal_found: on_action = {
            events = { resonance.1 }
            random_events = { 50 = resonance.1 150 = 0 }
        }
    "#,
    );
    assert_eq!(diagnostics(&db, p).as_slice(), &[]);
    let result = render(checked_mod(&db, p).unwrap());
    assert_eq!(result.files.len(), 2);
    assert_eq!(
        result.files[Path::new("common/on_actions/mod.txt")],
        include_bytes!("fixtures/on_actions.txt")
    );
    assert_eq!(result.files[Path::new("events/mod.txt")], b"ship_event = {\n    id = resonance.1\n    is_triggered_only = yes\n    hide_window = yes\n}\n");
}

#[test]
fn module_hooks_follow_child_declarations_and_stay_in_their_output_files() {
    let db = Database::default();
    let files = [
        ("src/mod.pdx", "module = story module = other"),
        (
            "src/story.pdx",
            "output_name = signal module = setup module = rewards",
        ),
        (
            "src/story/rewards.pdx",
            "on_entering_system = { random_events = { 20 = 0 } }",
        ),
        (
            "src/story/setup.pdx",
            "on_entering_system = { random_events = { 10 = 0 } }",
        ),
        (
            "src/other.pdx",
            "on_entering_system = { random_events = { 30 = 0 } }",
        ),
    ]
    .map(|(path, text)| File::new(&db, path.into(), text.into()));
    let p = Project::new(
        &db,
        "src/mod.pdx".into(),
        files.into(),
        pdx_rules::bundled(),
    );
    let result = round_trip_project(&db, p);
    let hook = |weight| {
        format!(
            "on_entering_system = {{\n    random_events = {{\n        {weight} = 0\n    }}\n}}\n"
        )
    };
    assert_eq!(
        result.files[Path::new("common/on_actions/signal.txt")],
        (hook(10) + &hook(20)).as_bytes()
    );
    assert_eq!(
        result.files[Path::new("common/on_actions/other.txt")],
        hook(30).as_bytes()
    );
}

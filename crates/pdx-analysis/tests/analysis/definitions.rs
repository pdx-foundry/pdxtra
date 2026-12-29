use pdx_analysis::{Argument, Code, Database, File, Project, Setter, definitions, diagnostics};
use std::path::Path;

fn project(db: &Database, source: &str) -> Project {
    let path = Path::new("src/mod.pdx");
    let file = File::new(db, path.into(), source.into());
    Project::new(db, path.into(), vec![file], pdx_rules::bundled())
}

#[test]
fn planned_technology_keeps_its_source_and_body() {
    let db = Database::default();
    let source = "# λ\ntech_x: technology = { area = physics tier = 1 category = { computing } cost = 2000 weight = 10 }\n";
    let project = project(&db, source);
    let result = definitions(&db, project);
    assert_eq!(result.output.len(), 1);
    let items = &result.output[Path::new("common/technology/mod.txt")];
    assert_eq!(items.len(), 1);
    assert_eq!(items, &result.index["technology"]["tech_x"]);
    let item = &items[0];
    assert_eq!(&item.origin.source.path, project.entry(&db));
    assert!(item.origin.expansion.is_empty());
    let text = &source[item.origin.source.range.clone()];
    assert_eq!(
        text,
        "tech_x: technology = { area = physics tier = 1 category = { computing } cost = 2000 weight = 10 }"
    );
    assert_eq!(item.syntax().text(), text);
    assert!(diagnostics(&db, project).is_empty());
}

#[test]
fn incomplete_definitions_keep_their_place_after_an_edit() {
    let mut db = Database::default();
    let project = project(
        &db,
        "old: technology = { area = physics tier = 1 category = { computing } cost = 2000 weight = 10 }",
    );
    assert!(definitions(&db, project).index["technology"].contains_key("old"));
    project.files(&db)[0]
        .set_text(&mut db)
        .to("z: technology = { area = physics tier = 1 category = { computing } cost = 2000 weight = 10 }\na: technology = { cost = }".into());
    let result = definitions(&db, project);
    let tech = &result.index["technology"];
    assert_eq!(tech.len(), 2);
    assert_eq!(
        result.output[Path::new("common/technology/mod.txt")],
        [tech["z"][0].clone(), tech["a"][0].clone()]
    );
    assert_eq!(diagnostics(&db, project)[0].code, Code::MissingValue);
}

#[test]
fn only_known_markers_produce_definitions() {
    let db = Database::default();
    let project = project(
        &db,
        "x = {}\ny: tecnology = {}\nz: technology = { area = physics tier = 1 category = { computing } cost = 2000 weight = 10 }",
    );
    let errors = diagnostics(&db, project);
    assert_eq!(errors.len(), 2);
    assert_eq!(errors[0].code, Code::MissingRegistryMarker);
    assert_eq!(errors[1].code, Code::UnknownKind);
    assert_eq!(
        errors[1].arguments,
        [Argument::SuggestedKind("technology".into())]
    );
    let result = definitions(&db, project);
    assert_eq!(result.items.len(), 3);
    assert_eq!(result.index.len(), 1);
    assert_eq!(
        result.output[Path::new("common/technology/mod.txt")],
        result.items[2..]
    );
}

#[test]
fn anonymous_top_level_block_has_no_marker() {
    let db = Database::default();
    let project = project(&db, "{ cost = 1 }");
    let errors = diagnostics(&db, project);
    assert_eq!(errors.len(), 1);
    assert_eq!(errors[0].code, Code::MissingRegistryMarker);
    assert_eq!(errors[0].location.range, 0..12);
}

#[test]
fn one_blocking_error_withholds_the_whole_plan() {
    let db = Database::default();
    for (source, code) in [
        ("bad = {}", Code::MissingRegistryMarker),
        ("bad: technology = { cost = }", Code::MissingValue),
        ("bad: unknown = {}", Code::UnknownKind),
    ] {
        let project = project(&db, &format!("good: technology = {{}}\n{source}"));
        assert_eq!(diagnostics(&db, project)[0].code, code);
        assert!(pdx_analysis::checked_mod(&db, project).is_none());
    }
}

#[test]
fn native_keys_require_one_registry() {
    let db = Database::default();
    let events = project(
        &db,
        "country_event = { id = probe.1 is_triggered_only = yes hide_window = yes }",
    );
    assert!(diagnostics(&db, events).is_empty());
    let result = definitions(&db, events);
    assert_eq!(
        result.index["event"]["probe.1"],
        result.output[Path::new("events/mod.txt")]
    );
    for key in ["random_list", "swap_type", "tradition_swap"] {
        let ambiguous = project(&db, &format!("{key} = {{}}"));
        assert_eq!(
            diagnostics(&db, ambiguous)[0].code,
            Code::MissingRegistryMarker
        );
    }
}

#[test]
fn prefix_and_base_type_restrict_plain_matches() {
    let db = Database::default();
    let mut rules = pdx_rules::Rules::default();
    for (name, base_type) in [("technology", None), ("swap", Some("technology".into()))] {
        rules.kinds.insert(
            name.into(),
            pdx_rules::RegistryKind {
                name: name.into(),
                paths: vec!["common/technology".into()],
                starts_with: Some("tech_".into()),
                base_type,
                ..Default::default()
            },
        );
    }
    let file = File::new(
        &db,
        "common/technology/test.txt".into(),
        "tech_x = {} other = {}".into(),
    );
    let project = Project::new(&db, "src/mod.pdx".into(), vec![file], rules.into());
    let result = definitions(&db, project);
    assert_eq!(result.items.len(), 1);
    assert!(result.index["technology"].contains_key("tech_x"));
}

#[test]
fn events_keep_all_matching_subtypes_per_declaration() {
    let db = Database::default();
    let file = File::new(
        &db,
        "events/test.txt".into(),
        "
        country_event = { id = probe.1 is_triggered_only = yes hide_window = yes }
        planet_event = { id = probe.1 base = missing.1 hide_window = no title = t desc = d picture = p }
    "
        .into(),
    );
    let project = Project::new(&db, "mod.pdx".into(), vec![file], pdx_rules::bundled());
    let events = &definitions(&db, project).index["event"]["probe.1"];
    assert_eq!(
        events[0].subtypes,
        ["country", "hidden", "triggered"].map(String::from).into()
    );
    assert_eq!(
        events[1].subtypes,
        ["inherited", "planet"].map(String::from).into()
    );
    assert!(diagnostics(&db, project).is_empty());
}

#[test]
fn starting_technology_only_uses_optional_cost() {
    let db = Database::default();
    let project = project(
        &db,
        "
        x: technology = { start_tech = yes start_tech = yes levels = -1 }
        y: technology = { start_tech = no levels = 101 }
    ",
    );
    let tech = &definitions(&db, project).index["technology"];
    assert_eq!(
        tech["x"][0].subtypes,
        ["start", "repeatable"].map(String::from).into()
    );
    assert!(tech["y"][0].subtypes.is_empty());
    let body = project.rules(&db).bodies["technology"][0].children();
    let costs = |id: &str| {
        tech[id][0]
            .applicable_rules(body)
            .iter()
            .filter(|r| r.literal_key() == Some("cost"))
            .map(|r| r.cardinality.min)
            .collect::<Vec<_>>()
    };
    assert_eq!(costs("x"), [0]);
    assert_eq!(costs("y"), [1, 1]);
}

#[test]
fn both_negated_conditions_must_hold() {
    let rules = pdx_rules::Rules::load(&[(
        "test.cwt",
        "
        types = { type[test] = { path = game/common/test
            subtype[a] = { a = yes }
            subtype[b] = { b = yes }
        } }
        test = { subtype[!a&!b] = { cost = int } }
    ",
    )])
    .unwrap();
    let db = Database::default();
    let file = File::new(
        &db,
        "mod.pdx".into(),
        "x: test = {} y: test = { a = yes } z: test = { b = yes }".into(),
    );
    let project = Project::new(&db, "mod.pdx".into(), vec![file], rules.into());
    let body = project.rules(&db).bodies["test"][0].children();
    let items = &definitions(&db, project).index["test"];
    assert_eq!(
        ["x", "y", "z"].map(|id| items[id][0].applicable_rules(body).len()),
        [1, 0, 0]
    );
}

#[test]
fn selectors_match_alternative_values_and_nested_fields() {
    let db = Database::default();
    let project = project(
        &db,
        "
        x: deposit = { station = shipclass_mining_station potential = { always = no } }
        y: deposit = { station = shipclass_research_station potential = { always = yes } }
        z: deposit = { station = other always = no }
    ",
    );
    let deposits = &definitions(&db, project).index["deposit"];
    assert_eq!(
        deposits["x"][0].subtypes,
        ["orbital", "not_dropped"].map(String::from).into()
    );
    assert_eq!(
        deposits["y"][0].subtypes,
        ["orbital"].map(String::from).into()
    );
    assert!(deposits["z"][0].subtypes.is_empty());
}

#[test]
fn modules_and_plain_events_share_game_ids() {
    let db = Database::default();
    let sources = [
        ("src/mod.pdx", "module = resonance"),
        (
            "src/resonance.pdx",
            "module = events\nmodule = technologies",
        ),
        (
            "src/resonance/technologies.pdx",
            "tech_resonance: technology = { area = physics tier = 2 category = { particles } }",
        ),
        (
            "src/resonance/events.pdx",
            "country_event = { id = probe.1 hide_window = yes is_triggered_only = yes immediate = { country_event = { id = legacy.1 } } }",
        ),
        (
            "events/legacy.txt",
            "country_event = { id = legacy.1 hide_window = yes is_triggered_only = yes trigger = { has_technology = tech_resonance } }",
        ),
    ];
    let files = sources
        .iter()
        .map(|(path, text)| File::new(&db, path.into(), (*text).into()))
        .collect();
    let p = Project::builder("src/mod.pdx".into(), files, pdx_rules::bundled())
        .complete(true)
        .new(&db);
    let index = &definitions(&db, p).index;
    assert_eq!(
        index["technology"]["tech_resonance"][0].origin.source.path,
        Path::new(sources[2].0)
    );
    let references = pdx_analysis::resolved_references(&db, p);
    for (from, id) in [(sources[3].0, "legacy.1"), (sources[4].0, "tech_resonance")] {
        assert!(
            references
                .iter()
                .any(|site| site.origin.source.path == Path::new(from) && site.id == id),
            "{references:?}"
        );
    }
}

#[test]
fn module_errors_point_to_the_declaration_and_its_first_use() {
    let db = Database::default();
    let p = project(&db, "module = echo\nmodule = echo");
    let errors = diagnostics(&db, p);
    assert_eq!(errors.len(), 2);
    assert_eq!(errors[0].code, Code::MissingModule);
    assert!(
        pdx_analysis::message(&errors[0])
            .contains(&Path::new("src").join("echo.pdx").display().to_string())
    );
    assert_eq!(errors[1].code, Code::DuplicateModule);
    assert_eq!(errors[1].related, [errors[0].location.clone()]);
    assert_eq!(errors[1].location.range, 23..27);
    assert!(pdx_analysis::checked_mod(&db, p).is_none());
}

#[test]
fn nested_declarations_cannot_repeat_an_ancestor_or_escape_the_directory() {
    let db = Database::default();
    let files = [
        ("src/mod.pdx", "module = echo"),
        ("src/echo.pdx", "module = events"),
        (
            "src/echo/events.pdx",
            "module = echo\nmodule = \"../draft\"",
        ),
    ]
    .map(|(path, text)| File::new(&db, path.into(), text.into()));
    let p = Project::new(
        &db,
        "src/mod.pdx".into(),
        files.into(),
        pdx_rules::bundled(),
    );
    let errors = diagnostics(&db, p);
    assert_eq!(errors.len(), 2, "{errors:?}");
    assert_eq!(errors[0].code, Code::CircularModule);
    assert_eq!(errors[1].code, Code::InvalidValue);
    assert!(
        errors
            .iter()
            .all(|d| d.location.path == Path::new("src/echo/events.pdx"))
    );
}

#[test]
fn duplicate_ids_keep_declaration_order_across_module_boundaries() {
    let db = Database::default();
    let files = [
        ("src/b.pdx", "x: technology = { tier = 3 }"),
        ("src/a.pdx", "x: technology = { tier = 2 }\nmodule = nested"),
        ("src/a/nested.pdx", "x: technology = { tier = 1 }"),
        (
            "src/mod.pdx",
            "x: technology = {}\nmodule = b\nmodule = a\nx: technology = {}",
        ),
    ]
    .map(|(path, text)| File::new(&db, path.into(), text.into()));
    let p = Project::new(
        &db,
        "src/mod.pdx".into(),
        files.into(),
        pdx_rules::bundled(),
    );
    let result = definitions(&db, p);
    let items = &result.index["technology"]["x"];
    assert_eq!(items, &result.items);
    let output = |name| &result.output[Path::new("common/technology").join(name).as_path()];
    assert_eq!(result.output.len(), 3);
    assert_eq!(output("mod.txt"), &[items[0].clone(), items[4].clone()]);
    assert_eq!(output("b.txt"), &items[1..2]);
    assert_eq!(output("a.txt"), &items[2..4]);
    let paths = items
        .iter()
        .map(|item| item.origin.source.path.as_path())
        .collect::<Vec<_>>();
    assert_eq!(
        paths,
        [
            "src/mod.pdx",
            "src/b.pdx",
            "src/a.pdx",
            "src/a/nested.pdx",
            "src/mod.pdx"
        ]
        .map(Path::new)
    );
    assert_eq!(items[0].origin.source.range.start, 0);
    assert!(items[4].origin.source.range.start > 0);
}

#[test]
fn output_name_conflicts_follow_declaration_order_and_point_to_the_first_owner() {
    let db = Database::default();
    for (first, second) in [
        ("music", "music"),
        ("Music", "music"),
        ("café", "cafe\u{301}"),
    ] {
        let files = vec![
            File::new(
                &db,
                "src/a.pdx".into(),
                format!("output_name = {second}").into(),
            ),
            File::new(
                &db,
                "src/z.pdx".into(),
                format!("output_name = {first}").into(),
            ),
            File::new(&db, "src/mod.pdx".into(), "module = z\nmodule = a".into()),
        ];
        let p = Project::new(&db, "src/mod.pdx".into(), files, pdx_rules::bundled());
        let errors = diagnostics(&db, p);
        assert_eq!(errors.len(), 1, "{errors:?}");
        let error = &errors[0];
        assert_eq!(error.code, Code::ConflictingOutputName);
        assert_eq!(error.location.path, Path::new("src/a.pdx"));
        assert_eq!(error.location.range, 14..14 + second.len());
        assert_eq!(error.related[0].path, Path::new("src/z.pdx"));
        assert_eq!(error.related[0].range, 14..14 + first.len());
        assert!(pdx_analysis::checked_mod(&db, p).is_none());
    }
}

#[test]
fn output_names_are_portable_filename_stems() {
    let db = Database::default();
    for name in [
        "",
        "..",
        "../other",
        r"a\b",
        "c:foo",
        "trailing.",
        "trailing ",
        "COM1",
        "lpt².test",
        "a?b",
        "a|b",
        &"a".repeat(252),
    ] {
        let p = project(
            &db,
            &format!("output_name = \"{name}\"\ntech: technology = {{}}"),
        );
        assert!(
            diagnostics(&db, p)
                .iter()
                .any(|d| d.code == Code::InvalidOutputName),
            "{name}"
        );
        assert!(definitions(&db, p).output.is_empty());
    }
}

#[test]
fn event_namespaces_require_a_scalar_assignment() {
    let db = Database::default();
    for source in ["namespace > story", "namespace = { foo = bar }"] {
        let p = project(&db, source);
        assert_eq!(diagnostics(&db, p)[0].code, Code::InvalidValue);
        assert!(pdx_analysis::checked_mod(&db, p).is_none());
    }
}

#[test]
fn inline_calls_cannot_supply_output_names() {
    let db = Database::default();
    let files = vec![
        File::new(&db, "src/mod.pdx".into(), "inline_script = rename".into()),
        File::new(&db, "common/inline_scripts/rename.txt".into(),
            "output_name = other\ncountry_event = { id = story.1 is_triggered_only = yes hide_window = yes }".into()),
    ];
    let p = Project::new(&db, "src/mod.pdx".into(), files, pdx_rules::bundled());
    let errors = diagnostics(&db, p);
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(errors[0].code, Code::NestedOutputName);
    assert_eq!(errors[0].location.path, Path::new("src/mod.pdx"));
    assert!(pdx_analysis::checked_mod(&db, p).is_none());
}

#[test]
fn navigation_follows_local_identities_in_reduced_mode() {
    let db = Database::default();
    let sources = [
        (
            "src/mod.pdx",
            r#"tech_probe: technology = { name = probe.1.name }
country_flag = surveyed
planet_flag = surveyed
test_condition: scripted_trigger = { $CONDITION$ }
guarded: scripted_trigger = { [[FLAG] is_ai = $X$ ] [[!FLAG] has_technology = $X$ ] }
scripted_trigger knows<country>(TECH) { has_technology = $TECH$ }
scripted_effect greet<country>() { set_country_flag = greeted }
country_event = { id = test.1 title = "probe.1.name" trigger = {
    has_country_flag = surveyed has_country_flag = greeted
    knows = { TECH = tech_probe }
    guarded = { FLAG = no X = tech_probe }
    guarded = { FLAG = yes X = tech_probe }
    test_condition = { CONDITION = "has_technology = tech_probe" }
    inline_script = check
} immediate = { greet = yes save_event_target_as = friend event_target:friend = { greet = yes } } }
country_event = { id = test.2 immediate = { save_event_target_as = friend } }
country_event = { id = test.3 trigger = { exists = event_target:friend } }
country_event = { id = test.4 immediate = { clear_global_event_target = home save_global_event_target_as = home event_target:home = { greet = yes } } }
country_event = { id = test.5 immediate = { save_global_event_target_as = home } }
"#,
        ),
        (
            "common/inline_scripts/check.txt",
            "has_technology = tech_probe",
        ),
        (
            "events/legacy.txt",
            "country_event = { id = legacy.1 title = probe.1.name desc = test.1.name }",
        ),
        (
            "localisation/test_l_english.yml",
            "\u{feff}l_english:\n probe.1.name:0 \"Test\"\n other:0 \"$probe.1.name|Y$\"",
        ),
        (
            "localisation/test_l_french.yml",
            "\u{feff}l_french:\n probe.1.name:0 \"Nom\"",
        ),
        (
            "interface/pictures.gfx",
            r#"spriteTypes = { spriteType = { name = "GFX_base" } spriteType = { name = "GFX_child" parent = "GFX_base" } }"#,
        ),
        ("sound/test.asset", r#"sound = { name = "GFX_base" }"#),
    ];
    let files = sources
        .iter()
        .map(|(p, s)| File::new(&db, (*p).into(), (*s).into()))
        .collect();
    let project = Project::new(&db, "src/mod.pdx".into(), files, pdx_rules::bundled());
    let lookup = |i: usize, context: &str, token: &str| {
        let (path, text) = sources[i];
        pdx_analysis::definitions_at(
            &db,
            project,
            Path::new(path),
            text.find(context).unwrap() + context.find(token).unwrap(),
        )
    };
    let at = |i: usize, token: &str| {
        let (path, text) = sources[i];
        let start = text.find(token).unwrap();
        pdx_analysis::Location {
            path: path.into(),
            range: start..start + token.len(),
        }
    };
    for (context, token) in [
        ("has_country_flag = surveyed", "surveyed"),
        ("has_country_flag = greeted", "greeted"),
        ("knows =", "knows"),
        ("greet =", "greet"),
        ("TECH = tech_probe", "tech_probe"),
        ("FLAG = no X = tech_probe", "tech_probe"),
        ("has_technology = tech_probe", "tech_probe"),
        ("event_target:friend =", "friend"),
    ] {
        let expected = at(0, token);
        assert_eq!(lookup(0, context, token), [expected], "{context}");
    }
    assert!(lookup(0, "FLAG = yes X = tech_probe", "tech_probe").is_empty());
    let start = sources[0].1.find("home event_target:home").unwrap();
    assert_eq!(
        lookup(0, "event_target:home", "home"),
        [pdx_analysis::Location {
            path: sources[0].0.into(),
            range: start..start + 4
        }]
    );
    assert!(lookup(0, "event_target:friend =", "event_target").is_empty());
    assert!(lookup(0, "exists = event_target:friend", "friend").is_empty());
    assert!(lookup(0, "title = \"probe.1.name", "probe.1.name").is_empty());
    assert_eq!(
        lookup(2, "test.1.name", "test.1.name"),
        [at(0, "\"probe.1.name\"")]
    );
    assert_eq!(lookup(1, "tech_probe", "tech_probe"), [at(0, "tech_probe")]);
    for (i, context) in [
        (0, "name = probe.1.name"),
        (2, "probe.1.name"),
        (3, "$probe.1.name"),
    ] {
        assert_eq!(
            lookup(i, context, "probe.1.name"),
            [at(3, "probe.1.name"), at(4, "probe.1.name")]
        );
    }
    assert_eq!(
        lookup(5, "parent = \"GFX_base", "GFX_base"),
        [at(5, "GFX_base")]
    );
}

#[test]
fn navigation_resolves_each_active_name_built_from_an_argument() {
    let db = Database::default();
    let source = r#"tech_one: technology = {}
other_one: technology = {}
probe: scripted_trigger = { has_technology = tech_$ID$ has_technology = other_$ID$ }
country_event = { id = probe.1 trigger = { probe = { ID = one } } }"#;
    let p = project(&db, source);
    let cursor = source.rfind("one").unwrap();
    let targets = pdx_analysis::definitions_at(&db, p, p.entry(&db), cursor);
    assert_eq!(
        targets
            .iter()
            .map(|t| &source[t.range.clone()])
            .collect::<Vec<_>>(),
        ["tech_one", "other_one"]
    );
    assert!(
        !pdx_analysis::mutation_sites(&db, p).iter().any(|s| s
            .origin
            .source
            .range
            .contains(&cursor))
    );
}

#[test]
fn navigation_uses_the_insertion_scope_for_flag_reads() {
    let db = Database::default();
    let source = r#"country_flag = seen
planet_flag = seen
probe: scripted_trigger = { capital_scope = { $CONDITION$ } }
country_event = { id = probe.1 trigger = {
    probe = { CONDITION = "timed_flag_days_left = { flag = seen value > 0 }" }
    probe = { CONDITION = { timed_flag_days_left = { flag = seen value > 0 } } }
} }"#;
    let p = project(&db, source);
    let planet = source.find("seen\nprobe").unwrap();
    for (cursor, _) in source.match_indices("seen value") {
        let targets = pdx_analysis::definitions_at(&db, p, p.entry(&db), cursor);
        assert_eq!(targets.len(), 1);
        assert_eq!(targets[0].range, planet..planet + 4);
    }
}

#[test]
fn navigation_shares_alternative_saves_across_target_reads() {
    let db = Database::default();
    let branches = "1 = { save_event_target_as = friend } ".repeat(32);
    let reads = "event_target:friend = { set_country_flag = seen } ".repeat(32);
    let source = format!(
        "country_event = {{ id = test.1 immediate = {{ random_list = {{ {branches} }} {reads} }} }}"
    );
    let p = project(&db, &source);
    let saves: Vec<_> = source
        .match_indices("friend }")
        .map(|(i, _)| i..i + 6)
        .collect();
    for (cursor, _) in source.match_indices("friend =") {
        let targets = pdx_analysis::definitions_at(&db, p, p.entry(&db), cursor);
        assert_eq!(
            targets.into_iter().map(|t| t.range).collect::<Vec<_>>(),
            saves
        );
    }
}

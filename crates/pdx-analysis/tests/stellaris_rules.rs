//! Pairs for corrections to the bundled Stellaris rules. The valid script has
//! no diagnostics. The invalid one gives exactly the listed codes.
use pdx_analysis::{Code, Database, File, Project, Severity, diagnostics};

fn codes(path: &str, text: &str) -> Vec<(Code, String)> {
    let db = Database::default();
    let project = Project::builder(
        path.into(),
        vec![File::new(&db, path.into(), text.into())],
        pdx_rules::bundled(),
    )
    .complete(true)
    .new(&db);
    diagnostics(&db, project)
        .iter()
        // The fixtures use game definitions and texts that are not in the project.
        .filter(|d| {
            !d.arguments.iter().any(|a| {
                matches!(a, pdx_analysis::Argument::ExpectedKind(kind)
                    if !kind.ends_with("_flag") && kind != "variable" && kind != "cluster_id")
            })
        })
        .map(|d| (d.code, text[d.location.range.clone()].to_owned()))
        .collect()
}

#[track_caller]
fn effects(valid: &str, invalid: &str, expected: &[(Code, &str)]) {
    let path = "common/scripted_effects/test.txt";
    let wrap = |body: &str| format!("probe = {{ {body} }}");
    assert_eq!(codes(path, &wrap(valid)), [], "{valid}");
    let found = codes(path, &wrap(invalid));
    let found: Vec<_> = found.iter().map(|(c, s)| (*c, s.as_str())).collect();
    assert_eq!(found, expected, "{invalid}");
}

#[test]
fn effect_forms() {
    use Code::*;
    effects(
        "if = { set_country_flag = a }",
        "if = { limit = { always = yes } limit = { always = no } }",
        &[(DuplicateField, "limit")],
    );
    effects(
        "while = { count < 3 set_country_flag = a }",
        "while = { count = 3 count = 4 set_country_flag = a }",
        &[(DuplicateField, "count")],
    );
    effects(
        "spawn_system = { min_distance >= 10 max_distance <= 20 initializer = random }",
        "spawn_system = { min_distance >= 10 min_jumps >= 2 initializer = random }",
        &[(InvalidOperator, ">=")],
    );
    effects(
        "trigger_megastructure_icon = no",
        "trigger_megastructure_icon = maybe",
        &[(InvalidValue, "maybe")],
    );
}

#[test]
fn names_set_by_effects() {
    use Code::*;
    effects(
        "set_variable = { variable = a value = 1 } clear_variable = a",
        "set_variable = { varable = a value = 1 }",
        &[(UnknownField, "varable"), (MissingField, "set_variable")],
    );
    effects(
        "subtract_variable = { which = a value = 1 } clear_variable = a",
        "multiply_variable = { which = b value = 1 }",
        &[(UnknownReference, "b")],
    );
    effects(
        "set_planet_flag = a remove_carrier_flag = a",
        "set_country_flag = a remove_carrier_flag = a",
        &[(UnknownReference, "a")],
    );
    effects(
        "if = { limit = { is_in_cluster = resource_cluster_5 } }",
        "if = { limit = { is_in_cluster = resource_cluster_6 } }",
        &[(UnknownReference, "resource_cluster_6")],
    );
}

#[test]
fn inherited_and_ship_events() {
    let path = "events/test.txt";
    let event =
        |kind: &str, fields: &str| format!("{kind} = {{ id = test.1 hide_window = yes {fields} }}");
    let weight = "weight_multiplier = { factor = 2 }";
    assert_eq!(
        codes(
            path,
            &event("country_event", &format!("base = test.2 {weight}"))
        ),
        []
    );
    assert_eq!(
        codes(path, &event("country_event", weight)),
        [(Code::UnknownField, "weight_multiplier".into())]
    );
    let triggers = "is_triggered_only = yes pre_triggers = { has_owner = yes }";
    assert_eq!(codes(path, &event("ship_event", triggers)), []);
    assert_eq!(
        codes(path, &event("fleet_event", triggers)),
        [(Code::UnknownField, "pre_triggers".into())]
    );
}

#[test]
fn definition_fields() {
    let tech = "common/technology/test.txt";
    let source = |weight: &str| {
        format!(
            "tech_a = {{ area = physics tier = 1 category = {{ computing }} weight = {weight} }}"
        )
    };
    assert_eq!(codes(tech, &source("0")), []);
    assert_eq!(
        codes(tech, &source("10")),
        [(Code::MissingField, "tech_a".into())]
    );

    let section = "common/section_templates/test.txt";
    let source = |group: &str| {
        format!(
            "ship_section_template = {{ key = \"A\" ship_size = corvette fits_on_slot = mid \
             entity = \"a\" icon = \"b\" prerequisites = {{ OR = {{ tech_a {group} = {{ tech_b tech_c }} }} }} }}"
        )
    };
    assert_eq!(codes(section, &source("AND")), []);
    assert_eq!(
        codes(section, &source("NAND")),
        [(Code::UnknownField, "NAND".into())]
    );
}

#[test]
fn derived_localization_keys() {
    let db = Database::default();
    let cases = [
        (
            "common/mutations/test.txt",
            "red_eye = { type = offensive icon = a ship_components = {} }",
            "RED_EYE",
            "RED_EYES",
        ),
        (
            "common/anomalies/test.txt",
            "wreck_cat = { desc = own_text }",
            "own_text",
            "own_texts",
        ),
        (
            "common/message_types/test.txt",
            "message_type = { key = A icon = b name = OWN_NAME }",
            "OWN_NAME",
            "OWN_NAMES",
        ),
    ];
    for (path, text, key, other) in cases {
        let missing = |db: &Database, key: &str| {
            let loc = format!("\u{feff}l_english:\n {key}: \"x\"\n");
            let files = vec![
                File::new(db, path.into(), text.into()),
                File::new(db, "localisation/a_l_english.yml".into(), loc.into()),
            ];
            let project = Project::builder(path.into(), files, pdx_rules::bundled())
                .complete(true)
                .new(db);
            diagnostics(db, project)
                .iter()
                .filter_map(|d| match &d.arguments[..] {
                    [pdx_analysis::Argument::Id(id), ..] => Some(id.clone()),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        assert!(!missing(&db, key).contains(&key.to_owned()), "{path}");
        assert!(missing(&db, other).contains(&key.to_owned()), "{path}");
        for derived in ["wreck_cat_desc", "MESSAGE_A_TITLE", "red_eye"] {
            assert!(!missing(&db, key).contains(&derived.to_owned()), "{path}");
        }
    }
}

#[test]
fn fields_required_only_when_the_game_checks_them() {
    let missing = |path: &str, text: &str| {
        codes(path, text)
            .iter()
            .filter(|(code, _)| *code == Code::MissingField)
            .count()
    };
    let class = |body: &str| {
        missing(
            "common/planet_classes/a.txt",
            &format!("pc_a = {{ {body} }}"),
        )
    };
    let colony = "colonizable = yes district_set = standard";
    assert_eq!(
        class(colony),
        class(&format!("{colony} icon_large = GFX_a")) + 1
    );
    for body in ["", "colonizable = no"] {
        assert_eq!(class(body), class(&format!("{body} icon_large = GFX_a")));
    }
    let building = "common/buildings/a.txt";
    let tier = codes(
        building,
        "building_a = { capital = yes capital_tier = high }",
    );
    assert!(
        tier.contains(&(Code::InvalidValue, "high".into())),
        "{tier:?}"
    );
}

#[test]
fn fields_that_the_game_documents() {
    use Code::*;
    for (path, valid, invalid, code, at) in [
        (
            "common/scripted_effects/a.txt",
            "a = { create_country = { flag = none } }",
            "a = { create_rebels = { flag = none } }",
            InvalidValue,
            "none",
        ),
        (
            "common/scripted_effects/a.txt",
            "a = { create_pop_group = { species = last_created size = 100 } }",
            "a = { create_pop_group = { species = newest_created size = 100 } }",
            InvalidValue,
            "newest_created",
        ),
        (
            "common/scripted_effects/a.txt",
            "a = { every_owned_pop_group = { limit = { has_pop_category = no } } }",
            "a = { every_owned_pop_group = { limit = { has_pop_category = maybe } } }",
            InvalidValue,
            "maybe",
        ),
        (
            "common/scripted_effects/a.txt",
            "a = { switch_to_ideology = { from = prev to = prev percentage = 1 } }",
            "a = { switch_to_ideology = { from = prev percentage = 1 } }",
            MissingField,
            "switch_to_ideology",
        ),
        (
            "common/ai_budget/a.txt",
            "a = { require_usable_edict = yes }",
            "a = { require_usable_edict = 3 }",
            InvalidValue,
            "3",
        ),
        (
            "common/governments/authorities/a.txt",
            "auth_a = { possible = { OR = { AND = { country_trigger = { is_ai = no } show_if_trigger_false = no show_trigger_if_true = no } } } }",
            "auth_a = { possible = { OR = { country_trigger = { is_ai = no } } } }",
            UnknownField,
            "country_trigger",
        ),
        (
            "common/governments/authorities/a.txt",
            "auth_a = { possible = { origin = { NOR = { show_if_met = no value = origin_a } } } }",
            "auth_a = { possible = { origin = { OR = { show_if_met = no value = origin_a } } } }",
            UnknownField,
            "show_if_met",
        ),
        (
            "common/buildings/a.txt",
            "building_a = { can_demolish = { always = no } }",
            "building_a = { can_demolish = sometimes }",
            InvalidValue,
            "sometimes",
        ),
        (
            "common/starbase_levels/a.txt",
            "starbase_a = { prevents_army_landing = no }",
            "starbase_a = { prevents_army_landings = no }",
            UnknownField,
            "prevents_army_landings",
        ),
    ] {
        let has = |text: &str| {
            codes(path, text)
                .iter()
                .any(|(c, s)| *c == code && (s == at || valid == text))
        };
        assert!(!has(valid), "{valid}: {:?}", codes(path, valid));
        assert!(has(invalid), "{invalid}: {:?}", codes(path, invalid));
    }
}

#[test]
fn a_government_change_can_add_one_civic() {
    let db = Database::default();
    let found = |field: &str| {
        let text = format!("a = {{ change_government = {{ {field} = civic_a }} }}");
        let path = "common/scripted_effects/a.txt";
        let files = vec![
            File::new(&db, path.into(), text.into()),
            File::new(
                &db,
                "common/governments/civics/a.txt".into(),
                "civic_a = {}".into(),
            ),
        ];
        let project = Project::builder(path.into(), files, pdx_rules::bundled())
            .complete(true)
            .new(&db);
        diagnostics(&db, project)
            .iter()
            .filter(|d| d.code == Code::UnknownField)
            .count()
    };
    assert_eq!(found("add_civic"), 0);
    assert_eq!(found("add_civics"), 1);
}

#[test]
fn a_field_that_vanilla_always_sets_gives_a_warning() {
    let db = Database::default();
    for (path, field, without, with) in [
        (
            "common/star_classes/a.txt",
            "arkship_picture",
            "sc_a = { class = a }",
            "sc_a = { class = a arkship_picture = \"a\" }",
        ),
        (
            "common/buildings/a.txt",
            "capital_tier",
            "building_a = { capital = yes }",
            "building_a = { capital = yes capital_tier = 0 }",
        ),
        (
            "common/buildings/a.txt",
            "capital_tier",
            "building_a = { capital = yes }",
            "building_a = { capital = no }",
        ),
    ] {
        let found = |text: &str| {
            let file = File::new(&db, path.into(), text.into());
            let project = Project::builder(path.into(), vec![file], pdx_rules::bundled()).new(&db);
            diagnostics(&db, project)
                .iter()
                .filter(|d| {
                    d.code == Code::MissingField && format!("{:?}", d.arguments).contains(field)
                })
                .map(|d| d.severity)
                .collect::<Vec<_>>()
        };
        assert_eq!(found(without), [Severity::Warning], "{without}");
        assert_eq!(found(with), [], "{with}");
    }
}

/// The localization keys that a script needs when the project has only `keys`.
fn missing_keys(path: &str, script: &str, keys: &[&str]) -> Vec<String> {
    let db = Database::default();
    let entries: String = keys.iter().map(|k| format!(" {k}: \"x\"\n")).collect();
    let loc = format!("\u{feff}l_english:\n{entries}");
    let files = vec![
        File::new(&db, path.into(), script.into()),
        File::new(&db, "localisation/a_l_english.yml".into(), loc.into()),
    ];
    let project = Project::builder(path.into(), files, pdx_rules::bundled())
        .complete(true)
        .new(&db);
    diagnostics(&db, project)
        .iter()
        .filter_map(|d| match &d.arguments[..] {
            [
                pdx_analysis::Argument::Id(id),
                pdx_analysis::Argument::ExpectedKind(kind),
                ..,
            ] if kind == "localization_key" => Some(id.clone()),
            _ => None,
        })
        .collect()
}

#[test]
fn a_tiered_leader_trait_can_use_the_basic_text() {
    let missing = |id: &str, body: &str, keys: &[&str]| {
        missing_keys("common/traits/a.txt", &format!("{id} = {{ {body} }}"), keys)
    };
    let leader = "leader_class = { commander }";
    let basic = ["wrecker", "wrecker_desc"];
    for id in ["wrecker_2", "wrecker_3"] {
        let desc = format!("{id}_desc");
        assert!(missing(id, leader, &basic).is_empty(), "{id}");
        assert!(missing(id, leader, &[id, &desc]).is_empty(), "{id}");
        assert_eq!(missing(id, leader, &["wrecker"]), [desc.as_str()]);
        assert_eq!(missing(id, leader, &["wrecker_desc"]), [id]);
        assert_eq!(missing(id, "cost = 1", &basic), [id, &desc]);
    }
    for id in ["wrecker_4", "wrecker2", "wrecker_12", "wrecker_2_3"] {
        assert_eq!(missing(id, leader, &basic), [id, &format!("{id}_desc")]);
    }
}

#[test]
fn an_empty_string_is_not_a_localization_key() {
    let missing = |name: &str| {
        missing_keys(
            "prescripted_countries/a.txt",
            &format!("a = {{ ship_prefix = {name} }}"),
            &[],
        )
    };
    assert!(!missing("\"\"").contains(&String::new()));
    assert!(missing("\"ABSENT\"").contains(&"ABSENT".to_owned()));
}

#[test]
fn inline_text_can_be_only_a_bracket_command() {
    let missing = |origin: &str| {
        missing_keys(
            "common/scripted_effects/a.txt",
            &format!("a = {{ give_specimen = {{ key = b origin = \"{origin}\" }} }}"),
            &[],
        )
    };
    assert!(missing("[from.GetName]").is_empty());
    for text in [
        "ABSENT",
        "The [from.GetName]",
        "[a.GetName][b.GetName]",
        "[]",
    ] {
        assert_eq!(missing(text), [text]);
    }

    let title = "country_event = { id = a.1 title = \"[from.GetName]\" }";
    assert!(missing_keys("events/a.txt", title, &[]).contains(&"[from.GetName]".to_owned()));
}

#[test]
fn a_pop_category_swap_name_takes_the_category_prefix() {
    let missing = |key: &str| {
        missing_keys(
            "common/pop_categories/a.txt",
            "a = { swappable_data = { swap_type = { name = guard trigger = { always = yes } } } }",
            &["pop_cat_a", "pop_cat_a_plural", "pop_cat_a_desc", key],
        )
    };
    assert!(missing("pop_cat_guard").is_empty());
    assert_eq!(missing("guard"), ["pop_cat_guard"]);
}

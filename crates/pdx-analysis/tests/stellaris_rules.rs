//! Pairs for corrections to the bundled Stellaris rules. The valid script has
//! no diagnostics. The invalid one gives exactly the listed codes.
use pdx_analysis::{Code, Database, File, Project, diagnostics};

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

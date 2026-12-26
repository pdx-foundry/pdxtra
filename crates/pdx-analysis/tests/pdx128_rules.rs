use pdx_analysis::{Code, Database, File, Project, diagnostics};

fn check_targets(kind: &str, field: &str, accepted: &[&str], rejected: &[&str]) {
    let db = Database::default();
    for target in accepted.iter().chain(rejected) {
        let body = field.replace("$target", target);
        let text = format!(
            "{kind}_event: event = {{ id = test.1 is_triggered_only = yes
            title = stub desc = stub picture = stub option = {{ name = stub }}
            {body} }}"
        );
        let file = File::new(&db, "mod.pdx".into(), text.clone().into());
        // Resolve alternatives such as planet classes alongside scope expressions.
        let project = Project::builder("mod.pdx".into(), vec![file], pdx_rules::bundled())
            .complete(true)
            .new(&db);
        let errors = diagnostics(&db, project);
        let mut mismatches = 0;
        for error in errors {
            let value = &text[error.location.range.clone()];
            if error.code == Code::UnknownReference && value == "stub" {
                continue;
            }
            assert_eq!(error.code, Code::ScopeMismatch, "{text} {errors:?}");
            assert_eq!(value, *target, "{text}");
            mismatches += 1;
        }
        assert_eq!(
            mismatches,
            usize::from(rejected.contains(target)),
            "{text} {errors:?}"
        );
    }
}

#[test]
fn pictures_accept_colonies_and_countries() {
    for key in ["planet_background", "city_level"] {
        check_targets(
            "country",
            &format!("picture_event_data = {{ {key} = $target }}"),
            &["capital_scope", "this", "home_planet"],
            &["last_created_fleet"],
        );
    }
}

#[test]
fn colony_conversion_is_specific_to_the_movement_target() {
    check_targets(
        "ship",
        "immediate = { auto_move_to_planet = { target = $target clear_auto_move_on_arrival = yes } }",
        &["owner.capital_scope", "owner.home_planet", "solar_system"],
        &["owner", "this"],
    );
    check_targets(
        "country",
        "trigger = { is_in_sensor_range = $target }",
        &["home_planet"],
        &["capital_scope"],
    );
}

#[test]
fn combat_effects_check_location_and_attacker_separately() {
    check_targets(
        "country",
        "immediate = { add_static_war_exhaustion = { attacker = this location = $target value_for_planet_destruction = 0.5 } }",
        &["capital_scope", "last_created_ship", "home_planet"],
        &["this"],
    );
    check_targets(
        "ship",
        "immediate = { damage_ship = { amount = 10 attacker = $target } }",
        &["this", "owner"],
        &["fleet"],
    );
}

#[test]
fn affected_country_takes_an_ideology_target() {
    check_targets(
        "country",
        "trigger = { is_affected_by_ideology = $target }",
        &["ideology"],
        &["this"],
    );
}

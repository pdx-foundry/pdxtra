use pdx_analysis::{Code, Database, File, Project, diagnostics};

fn check(path: &str, text: &str, expected: &[&str]) {
    let db = Database::default();
    let file = File::new(&db, path.into(), text.into());
    let project = Project::new(&db, path.into(), vec![file], pdx_rules::bundled());
    let errors = diagnostics(&db, project);
    let keys: Vec<_> = errors
        .iter()
        .map(|d| {
            assert_eq!(d.code, Code::ScopeMismatch, "{errors:?}");
            &text[d.location.range.clone()]
        })
        .collect();
    assert_eq!(keys, expected, "{errors:?}");
}

#[test]
fn army_cost_and_recruitment_have_distinct_from_scopes() {
    for (cost, potential, errors) in [
        ("is_nomadic", "is_sapient", &[][..]),
        (
            "is_sapient",
            "is_nomadic",
            &["is_sapient", "is_nomadic"][..],
        ),
    ] {
        check(
            "common/armies/test.txt",
            &format!(
                "probe = {{ resources = {{ cost = {{ trigger = {{ from = {{ {cost} = yes }} }} minerals = 100 }} }} potential = {{ from = {{ {potential} = yes }} }} }}"
            ),
            errors,
        );
    }
}

#[test]
fn planet_flags_accept_carrier_but_reject_country() {
    for (scope, errors) in [
        ("carrier", &[][..]),
        (
            "country",
            &[
                "set_planet_flag",
                "set_timed_planet_flag",
                "remove_planet_flag",
            ][..],
        ),
    ] {
        check(
            "events/test.txt",
            &format!(
                "{scope}_event = {{ id = test.1 hide_window = yes is_triggered_only = yes immediate = {{ set_planet_flag = a set_timed_planet_flag = {{ flag = b days = 4 }} remove_planet_flag = a }} }}"
            ),
            errors,
        );
    }
}

#[test]
fn only_the_orbital_planet_modifier_uses_planet_scope() {
    for (scope, errors) in [("planet", &[][..]), ("station", &["is_colony"][..])] {
        check(
            "common/megastructures/test.txt",
            &format!(
                "probe = {{ entity = probe_entity triggered_{scope}_modifier = {{ potential = {{ is_colony = yes }} }} }}"
            ),
            errors,
        );
    }
}

#[test]
fn overclock_checks_require_a_megastructure() {
    let conditions = "has_overclock = probe has_overclock_cooldown = no";
    let event = |body: &str| {
        format!(
            "system_event = {{ id = test.1 hide_window = yes is_triggered_only = yes trigger = {{ {body} }} }}"
        )
    };
    check(
        "events/test.txt",
        &event(&format!("any_system_megastructure = {{ {conditions} }}")),
        &[],
    );
    check(
        "events/test.txt",
        &event(conditions).replace("system_event", "country_event"),
        &["has_overclock", "has_overclock_cooldown"],
    );
}

#[test]
fn random_species_trait_filter_pushes_trait_and_preserves_country() {
    let event = |filter: &str| {
        format!("country_event = {{
        id = test.1 hide_window = yes is_triggered_only = yes
        immediate = {{ modify_species = {{ species = species add_random_species_trait = {{ {filter} }} }} }}
    }}")
    };
    check(
        "events/test.txt",
        &event(
            "trait_has_any_tag = { organic } trait_has_all_tags = { organic positive } prev = { is_nomadic = no }",
        ),
        &[],
    );
    check(
        "events/test.txt",
        &event("is_nomadic = no prev = { trait_has_any_tag = { organic } }"),
        &["is_nomadic", "trait_has_any_tag"],
    );
}

#[test]
fn leader_assignment_accepts_planets_and_ships_but_not_systems() {
    for scope in ["planet", "ship", "carrier", "system"] {
        let event = format!(
            "{scope}_event = {{
            id = test.1 hide_window = yes is_triggered_only = yes
            immediate = {{ assign_leader = event_target:probe }}
        }}"
        );
        check(
            "events/test.txt",
            &event,
            if scope == "system" {
                &["assign_leader"]
            } else {
                &[]
            },
        );
    }
}

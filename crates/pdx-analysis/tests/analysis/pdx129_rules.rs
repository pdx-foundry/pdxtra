//! Stellaris 4.6.2 callback scopes used by scripted trigger and effect calls.
use pdx_analysis::{Code, Database, File, Project, diagnostics};

fn mismatches(path: &str, text: &str, expected: &[&str]) {
    let db = Database::default();
    let file = File::new(&db, path.into(), text.into());
    let project = Project::new(&db, path.into(), vec![file], pdx_rules::bundled());
    let errors = diagnostics(&db, project);
    let found: Vec<_> = errors
        .iter()
        .filter(|d| d.code == Code::ScopeMismatch)
        .map(|d| &text[d.location.range.clone()])
        .collect();
    assert_eq!(found, expected, "{errors:?}");
}

#[test]
fn espionage_callbacks_run_on_the_operation_but_allow_uses_the_network() {
    mismatches(
        "common/espionage_operation_types/test.txt",
        r#"
        probe = {
            allow = { has_available_spy_power > 5 has_espionage_category = probe }
            on_roll_failed = { set_espionage_operation_flag = p add_spy_network_level = 1 }
            on_create = { set_espionage_operation_progress_locked = no add_spy_network_level = 1 }
        }
    "#,
        &[
            "has_espionage_category",
            "add_spy_network_level",
            "add_spy_network_level",
        ],
    );
}

#[test]
fn failed_roll_sets_the_operation_root_but_allow_keeps_the_spy_network() {
    mismatches(
        "common/espionage_operation_types/probe.txt",
        r#"
        probe = {
            allow = {
                root = { has_available_spy_power > 5 has_espionage_category = probe }
            }
            on_roll_failed = {
                root.spynetwork = { add_spy_network_level = 1 }
                root = { set_espionage_operation_flag = p add_spy_network_level = 1 }
            }
        }
    "#,
        &["has_espionage_category", "add_spy_network_level"],
    );
}

#[test]
fn background_weights_use_the_colony_not_the_pop_group() {
    for folder in ["pop_jobs", "pop_categories"] {
        mismatches(
            &format!("common/{folder}/test.txt"),
            r#"
            probe = {
                leader_background_class_weight = {
                    official = { modifier = { add = 1 is_colony = yes can_work_specific_job = a } }
                }
                leader_background_ethic_weight = {
                    ethic_spiritualist = { modifier = { add = 1 is_colony = yes can_work_specific_job = b } }
                }
            }
        "#,
            &["can_work_specific_job", "can_work_specific_job"],
        );
    }
}

#[test]
fn specimen_potential_keeps_the_country_scope() {
    mismatches(
        "common/specimens/test.txt",
        r#"
        probe = {
            triggered_country_modifier = {
                potential = { has_country_flag = x can_work_specific_job = job }
            }
        }
    "#,
        &["can_work_specific_job"],
    );
}

#[test]
fn a_fleet_filters_its_debris_one_ship_at_a_time() {
    mismatches(
        "events/test.txt",
        r#"
        fleet_event = {
            id = test.1 hide_window = yes is_triggered_only = yes
            immediate = {
                spawn_custom_debris = {
                    for = owner
                    should_add_ship_to_debris = { can_be_reanimated = yes has_fleet_flag = x }
                }
            }
        }
    "#,
        &["has_fleet_flag"],
    );
}

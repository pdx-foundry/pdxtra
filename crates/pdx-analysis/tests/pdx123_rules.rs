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

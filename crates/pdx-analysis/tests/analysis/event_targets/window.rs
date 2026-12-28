//! A global can have a different type in two windows only with a proven reset.
use super::*;

const CLEAR: &str = "clear_global_event_target = slot";
const REFILL: &str = "capital_scope = { save_global_event_target_as = slot }";
const CHECK: &str = "event_target:slot = { set_planet_flag = use_slot }";
const GUARD: &str = "occupied = { exists = event_target:slot }";
const RESET: &str =
    "reset_slots = { if = { limit = { occupied = yes } clear_global_event_target = slot } }";

fn visible(id: &str, body: &str) -> String {
    format!(
        "country_event = {{ id = {id} is_triggered_only = yes title = title desc = desc picture = GFX_event_test {body} }}"
    )
}

fn menu(effects: &str) -> String {
    event(
        "other.1",
        "immediate = { save_global_event_target_as = slot }",
    ) + &event("probe.1", &format!("immediate = {{ {effects} }}"))
}

fn conflicts(db: &Database, p: Project, text: &str) -> Vec<(String, String)> {
    diagnostics(db, p)
        .iter()
        .filter(|d| d.code == Code::ScopeMismatch)
        .map(|d| {
            let found = d
                .arguments
                .iter()
                .find_map(|arg| match arg {
                    Argument::ScopeType(ty) => Some(ty.clone()),
                    _ => None,
                })
                .unwrap();
            (text[d.location.range.clone()].to_owned(), found)
        })
        .collect()
}

fn wrong(command: &str, ty: &str) -> (String, String) {
    (command.to_owned(), ty.to_owned())
}

#[test]
fn only_the_post_reset_type_reaches_display_choices_and_after() {
    let db = Database::default();
    let text = event(
        "other.1",
        "immediate = { save_global_event_target_as = slot }",
    ) + r#"country_event = { id = probe.1 is_triggered_only = yes
            title = label picture = GFX_event_test
            trigger = { event_target:slot = { is_capital = yes } }
            desc = { trigger = { event_target:slot = { is_capital = yes } } text = label }
            option = {
                name = a
                trigger = { event_target:slot = { is_capital = yes } }
                allow = { event_target:slot = { is_ai = no } }
                event_target:slot = { set_planet_flag = good }
            }
            option = {
                name = b
                event_target:slot = { set_planet_flag = good }
            }
            after = { event_target:slot = { set_country_flag = wrong } }
            immediate = {
                reset_slots = yes
                while = { limit = { is_ai = yes } capital_scope = { insert_slot = yes } }
            }
        }"#;
    let effects = format!(
        "{RESET}
        insert_slot = {{ if = {{ limit = {{ NOT = {{ exists = event_target:slot }} }}
            save_global_event_target_as = slot }} }}"
    );
    let p = project(
        &db,
        &[
            (EVENTS, &text),
            (ACTIONS, ROOT),
            (EFFECTS, &effects),
            (TRIGGERS, GUARD),
        ],
    );
    assert_eq!(
        conflicts(&db, p, &text),
        [
            wrong("is_capital", "country"),
            wrong("is_ai", "colony"),
            wrong("set_country_flag", "colony")
        ],
        "{:?}",
        diagnostics(&db, p)
    );
    assert_eq!(counts(&db, p), (9, 0, 0));
}

#[test]
fn a_partial_clear_cannot_prove_a_new_lifetime() {
    for reset in [
        "",
        "if = { limit = { is_ai = yes } clear_global_event_target = slot }",
        "if = { limit = { exists = event_target:other } clear_global_event_target = slot }",
        "if = { limit = { exists = event_target:slot is_ai = yes } clear_global_event_target = slot }",
        "if = { limit = { exists = event_target:slot } set_country_flag = a clear_global_event_target = slot }",
        "if = { limit = { occupied = no } clear_global_event_target = slot }",
        "random = { chance = 50 clear_global_event_target = slot }",
    ] {
        let db = Database::default();
        let text = menu(&format!("{reset} {REFILL} {CHECK}"));
        let p = project(&db, &[(EVENTS, &text), (TRIGGERS, GUARD)]);
        assert_eq!(
            conflicts(&db, p, &text),
            [wrong("set_planet_flag", "country")],
            "{reset}, {:?}",
            diagnostics(&db, p)
        );
    }
}

#[test]
fn both_arms_must_clear_but_either_arm_can_refill() {
    let db = Database::default();
    for reset in [
        "if = { limit = { exists = event_target:slot } clear_global_event_target = slot }",
        "if = { limit = { is_ai = yes } clear_global_event_target = slot }
          else = { clear_global_event_target = slot }",
    ] {
        let text = menu(&format!(
            "{reset} if = {{ limit = {{ is_ai = no }} {REFILL} }} {CHECK}"
        ));
        let p = project(&db, &[(EVENTS, &text)]);
        assert!(diagnostics(&db, p).is_empty(), "{:?}", diagnostics(&db, p));
        assert_eq!(counts(&db, p).1, 0);
    }
    let text = menu(&format!(
        "{CLEAR}
        if = {{ limit = {{ is_ai = no }} {REFILL} }}
        else = {{ save_global_event_target_as = slot }}
        {CHECK} event_target:slot = {{ set_country_flag = wrong }}"
    ));
    let p = project(&db, &[(EVENTS, &text)]);
    assert_eq!(
        conflicts(&db, p, &text),
        [
            wrong("set_planet_flag", "country"),
            wrong("set_country_flag", "colony")
        ]
    );
    assert_eq!(counts(&db, p), (2, 0, 0));
}

#[test]
fn resets_need_a_refill_and_unknown_writes_do_not_become_known() {
    let db = Database::default();
    for setup in [
        CLEAR.to_string(),
        format!("{CLEAR} {REFILL} {CLEAR}"),
        format!("{CLEAR} {REFILL} unknown_writer = yes"),
    ] {
        let text = menu(&format!("{setup} {CHECK}"));
        let p = project(&db, &[(EVENTS, &text)]);
        assert_eq!(
            conflicts(&db, p, &text),
            [wrong("set_planet_flag", "country")],
            "{setup}"
        );
    }
    let text = menu(&format!(
        "{CLEAR} from = {{ save_global_event_target_as = slot }} {CHECK}"
    ));
    let p = project(&db, &[(EVENTS, &text)]);
    assert_eq!(counts(&db, p), (0, 1, 0));
    assert!(conflicts(&db, p, &text).is_empty());
}

#[test]
fn another_event_sees_all_saves_but_the_copy_keeps_its_own_type() {
    let db = Database::default();
    for delay in ["", "days = 5"] {
        let text = menu(&format!(
            "{CLEAR} {REFILL}
            event_target:slot = {{ save_global_event_target_as = selection }}
            country_event = {{ id = probe.2 {delay} }}
            {CHECK}"
        )) + &event(
            "probe.2",
            &format!(
                "immediate = {{
                {CHECK}
                event_target:selection = {{ set_planet_flag = valid set_country_flag = wrong }}
            }}"
            ),
        );
        let p = project(&db, &[(EVENTS, &text)]);
        assert_eq!(
            conflicts(&db, p, &text),
            [
                wrong("set_planet_flag", "country"),
                wrong("set_country_flag", "colony")
            ]
        );
        assert_eq!(counts(&db, p), (4, 0, 0));
    }
}

#[test]
fn only_a_possible_synchronous_writer_invalidates_the_window() {
    let db = Database::default();
    for (effect, body, interrupts) in [
        (
            "country_event = { id = probe.2 }",
            "immediate = { write_slot = yes }",
            true,
        ),
        (
            "country_event = { id = probe.2 days = 0 }",
            "immediate = { write_slot = yes }",
            true,
        ),
        (
            "country_event = { id = probe.2 random = 3 }",
            "immediate = { write_slot = yes }",
            true,
        ),
        (
            "country_event = { id = probe.2 days = 1 }",
            "immediate = { write_slot = yes }",
            false,
        ),
        (
            "country_event = { id = probe.2 }",
            "option = { name = a write_slot = yes }",
            false,
        ),
        (
            "country_event = { id = probe.2 }",
            "after = { write_slot = yes }",
            false,
        ),
        (
            "country_event = { id = probe.2 }",
            "immediate = { clear_global_event_target = other }",
            false,
        ),
        (
            "country_event = { id = probe.2 }",
            "immediate = { clear_global_event_targets = yes }",
            true,
        ),
        ("country_event = { id = probe.3 }", "", true),
        (
            "country_event = { id = probe.2 }",
            "immediate = { unknown_writer = yes }",
            true,
        ),
        (
            "country_event = { id = probe.2 }",
            "immediate = { trigger_hook = yes }",
            true,
        ),
        ("fire_on_action = { on_action = interesting }", "", true),
    ] {
        let text = menu(&format!("{CLEAR} {REFILL} {effect} {CHECK}"))
            + &visible("probe.2", body)
            + &event(
                "probe.4",
                "immediate = { country_event = { id = probe.5 } }",
            )
            + &event(
                "probe.5",
                "immediate = { write_slot = yes country_event = { id = probe.4 } }",
            );
        let effects = "write_slot = { save_global_event_target_as = slot }
            trigger_hook = { fire_on_action = { on_action = interesting } }";
        let actions = "interesting = { random_events = { 10 = probe.4 20 = 0 } }";
        let p = project(
            &db,
            &[(EVENTS, &text), (EFFECTS, effects), (ACTIONS, actions)],
        );
        let expected = if interrupts {
            vec![wrong("set_planet_flag", "country")]
        } else {
            vec![]
        };
        assert_eq!(
            conflicts(&db, p, &text),
            expected,
            "{effect}, {body}, {:?}",
            diagnostics(&db, p)
        );
        assert_eq!(counts(&db, p), (1, 0, 0));
    }
}

#[test]
fn overriding_a_library_guard_invalidates_the_reset_and_the_copied_type() {
    let mut db = Database::default();
    let text = menu(&format!(
        "reset_slots = yes {REFILL} event_target:slot = {{ save_global_event_target_as = selection }}"
    ));
    let lib = project(&db, &[(EVENTS, &text), (TRIGGERS, GUARD), (EFFECTS, RESET)]);
    let base = std::sync::Arc::new(facts(&db, lib));
    let reader = event(
        "consumer.1",
        "immediate = {
        event_target:selection = { set_planet_flag = valid set_country_flag = wrong }
    }",
    );
    let p = project(&db, &[(EVENTS, &reader), (TRIGGERS, "")]);
    p.set_vanilla(&mut db).to(Some(base.clone()));
    let overrides = p.files(&db)[1];
    for (trigger, expected) in [
        ("", vec![wrong("set_country_flag", "colony")]),
        (
            "occupied = { exists = event_target:slot is_ai = yes }",
            vec![
                wrong("set_planet_flag", "country"),
                wrong("set_country_flag", "colony"),
            ],
        ),
        (
            "occupied = { exists = event_target:other }",
            vec![
                wrong("set_planet_flag", "country"),
                wrong("set_country_flag", "colony"),
            ],
        ),
        (GUARD, vec![wrong("set_country_flag", "colony")]),
    ] {
        overrides.set_text(&mut db).to(trigger.into());
        assert_eq!(conflicts(&db, p, &reader), expected, "{trigger}");
        if trigger.is_empty() {
            assert_eq!(counts(&db, p), (1, 0, 0));
        }
        let mut fresh = Database::default();
        let q = project(&fresh, &[(EVENTS, &reader), (TRIGGERS, trigger)]);
        q.set_vanilla(&mut fresh).to(Some(base.clone()));
        assert_eq!(diagnostics(&db, p), diagnostics(&fresh, q));
        assert_eq!(counts(&db, p), counts(&fresh, q));
    }
}

#[test]
fn an_ambiguous_guard_or_a_local_with_the_same_name_blocks_the_proof() {
    let db = Database::default();
    let text = menu(&format!("reset_slots = yes {REFILL} {CHECK}"));
    let duplicate = format!("{GUARD}\n{GUARD}");
    let p = project(
        &db,
        &[(EVENTS, &text), (TRIGGERS, &duplicate), (EFFECTS, RESET)],
    );
    assert_eq!(
        conflicts(&db, p, &text),
        [wrong("set_planet_flag", "country")]
    );

    let text = menu(&format!(
        "capital_scope = {{ save_event_target_as = slot }} reset_slots = yes {REFILL} {CHECK}"
    ));
    let p = project(&db, &[(EVENTS, &text), (TRIGGERS, GUARD), (EFFECTS, RESET)]);
    assert!(conflicts(&db, p, &text).is_empty());
    assert_eq!(counts(&db, p), (0, 2, 0));
}

#[test]
fn an_option_cannot_start_a_new_isolated_window() {
    let db = Database::default();
    let text = menu("")
        + &visible(
            "probe.2",
            &format!("option = {{ name = a {CLEAR} {REFILL} {CHECK} }}"),
        );
    let p = project(&db, &[(EVENTS, &text)]);
    assert_eq!(
        conflicts(&db, p, &text),
        [wrong("set_planet_flag", "country")]
    );
}

#[test]
fn an_intervening_fire_invalidates_the_proof_only_for_the_name_it_can_change() {
    let db = Database::default();
    let text = event(
        "other.1",
        "immediate = { save_global_event_target_as = a save_global_event_target_as = b }",
    ) + &visible(
        "probe.1",
        "immediate = {
            clear_global_event_target = a clear_global_event_target = b
            capital_scope = { save_global_event_target_as = a save_global_event_target_as = b }
        }
        option = { name = pick
            country_event = { id = probe.2 }
            event_target:a = { set_planet_flag = wrong }
            event_target:b = { set_planet_flag = valid }
        }",
    ) + &event("probe.2", "immediate = { clear_global_event_target = a }");
    let p = project(&db, &[(EVENTS, &text)]);
    assert_eq!(
        conflicts(&db, p, &text),
        [wrong("set_planet_flag", "country")]
    );
    let error = diagnostics(&db, p)
        .iter()
        .find(|d| d.code == Code::ScopeMismatch)
        .unwrap();
    assert_eq!(
        error.location.range.start,
        text.find("set_planet_flag").unwrap()
    );
}

#[test]
fn a_definite_refill_blocks_an_absence_fallback() {
    let db = Database::default();
    for (first, fallback) in [
        ("save_global_event_target_as = slot", false),
        (
            "if = { limit = { is_ai = no } save_global_event_target_as = slot }
         else = { save_global_event_target_as = slot }",
            false,
        ),
        (
            "if = { limit = { is_ai = no } save_global_event_target_as = slot }",
            true,
        ),
    ] {
        let text = menu(&format!(
            "{CLEAR} {first}
            if = {{ limit = {{ NOT = {{ exists = event_target:slot }} }} {REFILL} }}
            event_target:slot = {{ set_country_flag = selected }}"
        ));
        let p = project(&db, &[(EVENTS, &text)]);
        let expected = if fallback {
            vec![wrong("set_country_flag", "colony")]
        } else {
            vec![]
        };
        assert_eq!(conflicts(&db, p, &text), expected, "{first}");
        assert_eq!(counts(&db, p), (2, 0, 0));
    }
}

#[test]
fn only_immediate_work_can_interrupt_a_refill() {
    let db = Database::default();
    for (body, interrupts) in [
        (
            "immediate = { tooltip = { clear_global_event_target = slot } }",
            false,
        ),
        (
            "immediate = { every_owned_fleet = { queue_actions = { effect = { id = later clear_global_event_target = slot } } } }",
            false,
        ),
        (
            "immediate = { tooltip = { set_country_flag = ignored } clear_global_event_target = slot }",
            true,
        ),
        ("base = other.1", true),
    ] {
        let text = menu(&format!(
            "{CLEAR} {REFILL} country_event = {{ id = probe.2 }} {CHECK}"
        )) + &event("probe.2", body);
        let p = project(&db, &[(EVENTS, &text)]);
        let expected = if interrupts {
            vec![wrong("set_planet_flag", "country")]
        } else {
            vec![]
        };
        assert_eq!(
            conflicts(&db, p, &text),
            expected,
            "{body}, {:?}",
            diagnostics(&db, p)
        );
    }
}

#[test]
fn the_absent_arm_drops_prior_refills_without_losing_the_reset() {
    let db = Database::default();
    let text = menu(&format!(
        "{CLEAR}
        if = {{ limit = {{ is_ai = yes }} {REFILL} }}
        if = {{ limit = {{ NOT = {{ exists = event_target:slot }} }}
            save_global_event_target_as = slot
            event_target:slot = {{ set_country_flag = valid }}
        }}
        event_target:slot = {{ set_country_flag = wrong }}"
    ));
    let p = project(&db, &[(EVENTS, &text)]);
    mismatch(diagnostics(&db, p), &text, "set_country_flag", "colony");
    assert_eq!(
        diagnostics(&db, p)[0].location.range.start,
        text.rfind("set_country_flag").unwrap()
    );
    assert_eq!(counts(&db, p), (3, 0, 0));
}

#[test]
fn a_tooltip_cannot_publish_a_global_but_a_queued_effect_can() {
    let db = Database::default();
    let effects = "publish = { save_global_event_target_as = slot }";
    for (effect, expected) in [
        ("tooltip = { save_global_event_target_as = slot }", None),
        ("tooltip = { publish = yes }", None),
        (
            "every_owned_fleet = { queue_actions = { effect = { id = later save_global_event_target_as = slot } } }",
            Some("fleet"),
        ),
    ] {
        let text = event(
            "probe.1",
            &format!("immediate = {{ {CLEAR} {REFILL} {effect} }}"),
        ) + &event(
            "probe.2",
            "trigger = { event_target:slot = { is_capital = yes } }",
        );
        let scripts = if effect.contains("publish") {
            effects
        } else {
            ""
        };
        let p = project(&db, &[(EVENTS, &text), (EFFECTS, scripts)]);
        let expected = expected
            .into_iter()
            .map(|ty| wrong("is_capital", ty))
            .collect::<Vec<_>>();
        assert_eq!(
            conflicts(&db, p, &text),
            expected,
            "{effect}, {:?}",
            diagnostics(&db, p)
        );
        assert_eq!(counts(&db, p), (1, 0, 0));
    }
}

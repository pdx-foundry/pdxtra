use pdx_analysis::{Code, Database, File, Project, Setter, checked_mod, diagnostics, facts};

const EVENT: &str =
    "signal: country_event = { id = probe.1 is_triggered_only = yes hide_window = yes }";
const CALLERS: &str = "
    module = story
    country_event = {
        id = probe.2 is_triggered_only = yes hide_window = yes
        immediate = { country_event = { id = signal } }
    }
    on_game_start_country = { events = { signal } random_events = { 1 = signal 5 = 0 } }";

#[test]
fn changing_a_name_rechecks_callers_but_only_exports_the_game_id() {
    let mut db = Database::default();
    let caller = File::new(&db, "src/mod.pdx".into(), CALLERS.into());
    let story = File::new(&db, "src/story.pdx".into(), EVENT.into());
    let project = Project::new(
        &db,
        "src/mod.pdx".into(),
        vec![caller, story],
        pdx_rules::bundled(),
    );
    for complete in [false, true] {
        project.set_complete(&mut db).to(complete);
        assert_eq!(diagnostics(&db, project), &[]);
        let exported = facts(&db, project);
        assert!(exported.ids["event"].contains_key("probe.1"));
        assert!(!exported.ids["event"].contains_key("signal"));

        story
            .set_text(&mut db)
            .to(EVENT.replace("signal", "echo").into());
        let errors = diagnostics(&db, project);
        assert_eq!(errors.len(), 3, "{errors:?}");
        for error in errors {
            assert_eq!(error.code, Code::UnknownReference);
            assert_eq!(&CALLERS[error.location.range.clone()], "signal");
        }
        assert!(checked_mod(&db, project).is_none());
        story.set_text(&mut db).to(EVENT.into());
    }
}

#[test]
fn named_events_require_an_explicit_id_and_cannot_shadow_a_direct_id() {
    let mut db = Database::default();
    let file = File::new(&db, "src/mod.pdx".into(), "".into());
    let project = Project::new(&db, "src/mod.pdx".into(), vec![file], pdx_rules::bundled());
    for field in ["", "id = {}", "id = \"bad id\"", "id = other_name"] {
        let source = EVENT.replace("id = probe.1", field);
        file.set_text(&mut db).to(source.clone().into());
        let error = &diagnostics(&db, project)[0];
        assert_eq!(error.code, Code::InvalidRegistryMarker);
        assert_eq!(&source[error.location.range.clone()], "country_event");
        assert!(checked_mod(&db, project).is_none());
    }
    file.set_text(&mut db).to(format!(
        "{EVENT}\ncountry_event = {{ id = signal is_triggered_only = yes hide_window = yes }}"
    )
    .into());
    assert_eq!(diagnostics(&db, project)[0].code, Code::AmbiguousEventName);
}

#[test]
fn event_names_keep_scope_contracts_and_event_types() {
    let mut db = Database::default();
    let caller = File::new(&db, "src/mod.pdx".into(), CALLERS.into());
    let story = File::new(&db, "src/story.pdx".into(), EVENT.into());
    let project = Project::new(
        &db,
        "src/mod.pdx".into(),
        vec![caller, story],
        pdx_rules::bundled(),
    );
    story
        .set_text(&mut db)
        .to(EVENT.replace("probe.1", "probe.1 from = planet").into());
    let errors = diagnostics(&db, project);
    assert!(
        errors.iter().any(|e| e.code == Code::EventScopeMismatch
            && e.location.range.start == CALLERS.find("signal").unwrap()),
        "{errors:?}"
    );

    story
        .set_text(&mut db)
        .to(EVENT.replace("country_event", "planet_event").into());
    for complete in [false, true] {
        project.set_complete(&mut db).to(complete);
        let errors = diagnostics(&db, project);
        assert_eq!(
            errors
                .iter()
                .filter(|e| e.code == Code::ScopeMismatch)
                .count(),
            2,
            "{errors:?}"
        );
        assert!(
            errors.iter().any(|e| e.code == Code::UnknownReference
                && e.location.range.start == CALLERS.find("signal").unwrap()),
            "{errors:?}"
        );
    }
}

#[test]
fn shared_script_arguments_cannot_change_a_flag() {
    let mut db = Database::default();
    let file = File::new(&db, "src/mod.pdx".into(), "".into());
    let template = File::new(&db, "common/inline_scripts/fire.txt".into(), "".into());
    let project = Project::new(
        &db,
        "src/mod.pdx".into(),
        vec![file, template],
        pdx_rules::bundled(),
    );
    for inline in [true, false] {
        for mixed in [false, true] {
            let fire = "country_event = { id = $WHICH$ }";
            let other = if mixed {
                "set_country_flag = $WHICH$"
            } else {
                fire
            };
            let body = format!("{fire} {other}");
            let (script, call) = if inline {
                template.set_text(&mut db).to(body.into());
                (
                    String::new(),
                    "inline_script = { script = fire WHICH = signal }",
                )
            } else {
                (
                    format!("fire: scripted_effect = {{ {body} }}"),
                    "fire = { WHICH = signal }",
                )
            };
            let source = format!(
                "{EVENT}\n{script}\ncountry_event = {{ id = probe.2 hide_window = yes is_triggered_only = yes immediate = {{ {call} }} }}"
            );
            file.set_text(&mut db).to(source.clone().into());
            let errors = diagnostics(&db, project);
            if mixed {
                assert_eq!(errors.len(), 1, "{errors:?}");
                assert_eq!(errors[0].code, Code::InvalidValue);
                assert_eq!(&source[errors[0].location.range.clone()], "signal");
            } else {
                assert!(errors.is_empty(), "{errors:?}");
                let checked = checked_mod(&db, project).unwrap();
                assert_eq!(
                    checked.output().event_ids.values().collect::<Vec<_>>(),
                    ["probe.1"]
                );
            }
        }
    }
}

#[test]
fn variables_are_replaced_only_at_event_uses() {
    let mut db = Database::default();
    let source =
        format!("@chosen = signal\n{EVENT}\non_game_start_country = {{ events = {{ @chosen }} }}");
    let file = File::new(&db, "src/mod.pdx".into(), source.clone().into());
    let project = Project::new(&db, "src/mod.pdx".into(), vec![file], pdx_rules::bundled());
    let checked = checked_mod(&db, project).unwrap();
    let edits = &checked.output().event_ids;
    assert_eq!(edits.len(), 1);
    let (location, id) = edits.iter().next().unwrap();
    assert_eq!(location.range.start, source.rfind("@chosen").unwrap());
    assert_eq!(id, "probe.1");

    file.set_text(&mut db)
        .to(source.replacen("signal", "stale", 1).into());
    assert_eq!(diagnostics(&db, project)[0].code, Code::UnknownReference);
}

#[test]
fn shared_event_defaults_cannot_change_a_flag() {
    let db = Database::default();
    let source = format!(
        "{EVENT}
        scripted_effect check_story<country>(WHICH: event = signal) {{
            if = {{ limit = {{ has_active_event = {{ $WHICH$ }} }} }}
            set_country_flag = $WHICH$
        }}"
    );
    let file = File::new(&db, "src/mod.pdx".into(), source.clone().into());
    let project = Project::new(&db, "src/mod.pdx".into(), vec![file], pdx_rules::bundled());
    let errors = diagnostics(&db, project);
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(errors[0].code, Code::InvalidValue);
    assert_eq!(
        errors[0].location.range.start,
        source.rfind("signal").unwrap()
    );
}

#[test]
fn named_references_navigate_to_the_same_event_as_direct_ids() {
    let db = Database::default();
    let source = format!("{EVENT}
        fire: scripted_effect = {{ country_event = {{ id = $WHICH$ }} }}
        scripted_effect check_story<country>(WHICH: event = signal) {{
            if = {{ limit = {{ has_active_event = {{ $WHICH$ }} }} }}
        }}
        country_event = {{
            id = probe.2 hide_window = yes is_triggered_only = yes
            immediate = {{
                country_event = {{ id = signal }}
                fire = {{ WHICH = signal }}
            }}
        }}
        on_game_start_country = {{ events = {{ signal probe.1 }} random_events = {{ 5 = signal }} }}");
    let file = File::new(&db, "src/mod.pdx".into(), source.clone().into());
    let p = Project::new(&db, "src/mod.pdx".into(), vec![file], pdx_rules::bundled());
    assert_eq!(diagnostics(&db, p), &[]);
    let path = p.entry(&db);
    let declaration = source.find("probe.1").unwrap();
    let mut uses: Vec<_> = source
        .match_indices("signal")
        .skip(1)
        .map(|(start, name)| start..start + name.len())
        .collect();
    let direct = source.rfind("probe.1").unwrap();
    uses.push(direct..direct + "probe.1".len());
    uses.sort_by_key(|span| span.start);
    for span in &uses {
        let targets = pdx_analysis::definitions_at(&db, p, path, span.start);
        assert_eq!(targets.len(), 1, "{span:?}");
        assert_eq!(targets[0].range, declaration..declaration + "probe.1".len());
    }
    let references = pdx_analysis::references_at(&db, p, path, declaration, false);
    assert_eq!(
        references
            .into_iter()
            .map(|site| site.range)
            .collect::<Vec<_>>(),
        uses
    );
}

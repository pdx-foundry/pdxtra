use pdx_analysis::{
    Argument, Code, Database, File, Project, Setter, diagnostics, parse, value_sets,
};
use pdx_rules::Rules;
use std::sync::{Arc, Mutex};

#[salsa::db]
#[derive(Clone)]
struct LoggedDatabase {
    storage: salsa::Storage<Self>,
}

#[salsa::db]
impl salsa::Database for LoggedDatabase {}

fn log_query(query: &'static str) -> (LoggedDatabase, Arc<Mutex<Vec<salsa::DatabaseKeyIndex>>>) {
    let log = Arc::new(Mutex::new(Vec::new()));
    let events = log.clone();
    let db = LoggedDatabase {
        storage: salsa::Storage::new(Some(Box::new(move |event| {
            if let salsa::EventKind::WillExecute { database_key } = event.kind
                && format!("{database_key:?}").starts_with(query)
            {
                events.lock().unwrap().push(database_key);
            }
        }))),
    };
    (db, log)
}

#[test]
fn only_the_edited_file_is_parsed_again() {
    let (mut db, log) = log_query("parse_file(");
    let source = "tech_x: technology = { area = physics tier = 1 category = { computing } cost = 2000 weight = 10 }";
    let entry = File::new(&db, "mod.pdx".into(), source.into());
    let other = File::new(&db, "other.txt".into(), source.into());
    let project = Project::new(
        &db,
        "mod.pdx".into(),
        vec![entry, other],
        pdx_rules::bundled(),
    );
    assert!(diagnostics(&db, project).is_empty());
    assert!(
        parse(&db, entry)
            .root()
            .entries()
            .next()
            .unwrap()
            .marker()
            .is_some()
    );
    assert!(
        parse(&db, other)
            .root()
            .entries()
            .next()
            .unwrap()
            .marker()
            .is_none()
    );
    let initial = std::mem::take(&mut *log.lock().unwrap());
    assert_eq!(initial.len(), 2);
    other.set_text(&mut db).to("cost =".into());
    let errors = diagnostics(&db, project);
    assert_eq!(errors.len(), 1);
    assert_eq!(errors[0].code, Code::MissingValue);
    assert_eq!(&errors[0].location.path, other.path(&db));
    assert_eq!(*log.lock().unwrap(), [initial[1]]);
}

#[test]
fn moving_script_evidence_does_not_recheck_unrelated_event_fields() {
    let (mut db, log) = log_query("inferred_fields(");
    let script = File::new(
        &db,
        "common/scripted_effects/test.txt".into(),
        "mark = { set_country_flag = seen }".into(),
    );
    let event = File::new(
        &db,
        "events/test.txt".into(),
        "country_event = { id = test.1 hide_window = yes is_triggered_only = yes
            immediate = { save_event_target_as = who event_target:who = { mark = yes } }
        }"
        .into(),
    );
    let p = Project::builder("mod.pdx".into(), vec![script, event], pdx_rules::bundled())
        .complete(true)
        .new(&db);
    assert!(diagnostics(&db, p).is_empty());
    let initial = std::mem::take(&mut *log.lock().unwrap());
    assert_eq!(initial.len(), 1);

    script
        .set_text(&mut db)
        .to("mark = {   set_country_flag = seen }".into());
    assert!(diagnostics(&db, p).is_empty());
    assert!(log.lock().unwrap().is_empty());

    script
        .set_text(&mut db)
        .to("mark = { set_ship_flag = seen }".into());
    assert_eq!(diagnostics(&db, p)[0].code, Code::ScopeMismatch);
}

#[test]
fn only_changes_to_event_calls_recompute_incoming_scopes() {
    let (mut db, log) = log_query("event_scopes(");
    let source = "country_event = { id = probe.1 is_triggered_only = yes hide_window = yes
        immediate = { set_country_flag = seen country_event = { id = probe.2 } }
    }";
    let file = File::new(&db, "events/test.txt".into(), source.into());
    let p = Project::builder("mod.pdx".into(), vec![file], pdx_rules::bundled())
        .complete(true)
        .new(&db);
    diagnostics(&db, p);
    let initial = std::mem::take(&mut *log.lock().unwrap());
    assert_eq!(initial.len(), 1);

    file.set_text(&mut db)
        .to(source.replace("seen", "other").into());
    diagnostics(&db, p);
    assert!(log.lock().unwrap().is_empty());

    file.set_text(&mut db)
        .to(source.replace("probe.2", "probe.3").into());
    diagnostics(&db, p);
    assert_eq!(*log.lock().unwrap(), initial);
}

#[test]
fn moving_target_sites_updates_diagnostics_without_solving_the_graph_again() {
    let (mut db, log) = log_query("target_solution(");
    let source = "country_event = { id = probe.1 hide_window = yes is_triggered_only = yes
        immediate = {
            set_country_flag = seen
            capital_scope = { save_event_target_as = world }
            event_target:world = { set_country_flag = wrong }
            save_event_target_as = world
        }
    }";
    let file = File::new(&db, "events/test.txt".into(), source.into());
    let p = Project::builder("mod.pdx".into(), vec![file], pdx_rules::bundled())
        .complete(true)
        .new(&db);
    let check = |db: &LoggedDatabase, text: &str| {
        let errors = diagnostics(db, p);
        assert_eq!(errors.len(), 2, "{errors:?}");
        let mismatch = errors
            .iter()
            .find(|d| d.code == Code::ScopeMismatch)
            .unwrap();
        assert_eq!(
            mismatch.location.range.start,
            text.rfind("set_country_flag").unwrap()
        );
        let warning = errors
            .iter()
            .find(|d| d.code == Code::EventTargetOverwrite)
            .unwrap();
        assert_eq!(warning.location.range.start, text.rfind("world").unwrap());
        assert_eq!(warning.related[0].range.start, text.find("world").unwrap());
    };
    check(&db, source);
    let initial = std::mem::take(&mut *log.lock().unwrap());
    assert_eq!(initial.len(), 1);

    let shifted = source.replace("seen", "seen_pdx_missing");
    file.set_text(&mut db).to(shifted.clone().into());
    check(&db, &shifted);
    assert!(log.lock().unwrap().is_empty());

    let changed = shifted.replace("capital_scope", "root");
    file.set_text(&mut db).to(changed.into());
    assert!(diagnostics(&db, p).is_empty(), "{:?}", diagnostics(&db, p));
    assert_eq!(*log.lock().unwrap(), initial);
}

#[test]
fn moving_a_sprite_use_preserves_the_lookup_and_moves_the_error() {
    let (mut db, log) = log_query("asset_diagnostics(");
    let sprite = File::new(
        &db,
        "interface/test.gfx".into(),
        "spriteTypes = { spriteType = { name = broken texturefile = gfx/missing.dds } }".into(),
    );
    let library = Project::new(&db, "mod.pdx".into(), vec![sprite], pdx_rules::bundled());
    let source = "country_event = { id = test.1 title = title desc = description picture = broken is_triggered_only = yes option = { name = choice } }";
    let file = File::new(&db, "events/test.txt".into(), source.into());
    let p = Project::builder("mod.pdx".into(), vec![file], pdx_rules::bundled())
        .vanilla(Some(pdx_analysis::facts(&db, library).into()))
        .new(&db);
    let check = |db: &LoggedDatabase, text: &str| {
        let problem = diagnostics(db, p)
            .iter()
            .find(|error| error.code == Code::MissingTexture)
            .unwrap();
        assert_eq!(problem.location.range.start, text.find("broken").unwrap());
    };
    check(&db, source);
    let initial = std::mem::take(&mut *log.lock().unwrap());
    assert_eq!(initial.len(), 1);

    let shifted = source.replace("title = title", "title = title_pdx_missing");
    file.set_text(&mut db).to(shifted.clone().into());
    check(&db, &shifted);
    assert!(log.lock().unwrap().is_empty());

    file.set_text(&mut db)
        .to(shifted.replace("broken", "absent").into());
    assert!(
        !diagnostics(&db, p)
            .iter()
            .any(|d| d.code == Code::MissingTexture)
    );
    assert_eq!(*log.lock().unwrap(), initial);
}

#[test]
fn unrelated_reference_edits_reuse_asset_checks() {
    let (mut db, log) = log_query("asset_diagnostics(");
    let sprite = File::new(
        &db,
        "interface/test.gfx".into(),
        "spriteTypes = { spriteType = { name = probe texturefile = gfx/a.dds } }".into(),
    );
    let source = "country_event = { id = probe.1 hide_window = yes is_triggered_only = yes trigger = { has_technology = tech_a } }";
    let event = File::new(&db, "events/test.txt".into(), source.into());
    let p = Project::builder("mod.pdx".into(), vec![sprite, event], pdx_rules::bundled())
        .complete(true)
        .new(&db);
    let check = |db: &LoggedDatabase, id: &str, texture: &str| {
        let errors = diagnostics(db, p);
        assert!(
            errors
                .iter()
                .any(|error| error.code == Code::UnknownReference
                    && error.arguments.contains(&Argument::Id(id.into())))
        );
        assert!(errors.iter().any(|error| error.code == Code::MissingTexture
            && error.arguments == [Argument::Id(texture.into())]));
    };
    check(&db, "tech_a", "gfx/a.dds");
    let initial = std::mem::take(&mut *log.lock().unwrap());
    assert_eq!(initial.len(), 1);

    event
        .set_text(&mut db)
        .to(source.replace("tech_a", "tech_missing").into());
    check(&db, "tech_missing", "gfx/a.dds");
    assert!(log.lock().unwrap().is_empty());

    let edited = sprite.text(&db).replace("gfx/a.dds", "gfx/b.dds");
    sprite.set_text(&mut db).to(edited.into());
    check(&db, "tech_missing", "gfx/b.dds");
    assert_eq!(*log.lock().unwrap(), initial);
}

#[test]
fn editing_a_reference_reuses_the_other_files_field_checks() {
    let (mut db, log) = log_query("file_fields(");
    let rules = Rules::load(&[(
        "test.cwt",
        r#"
        types = { type[node] = { path = "game/common/nodes" } }
        node = { target = <node> }
    "#,
    )])
    .unwrap();
    let a = File::new(
        &db,
        "common/nodes/a.txt".into(),
        "a = { target = b }".into(),
    );
    let b = File::new(
        &db,
        "common/nodes/b.txt".into(),
        "b = { target = a }".into(),
    );
    let project = Project::builder("mod.pdx".into(), vec![a, b], rules.into())
        .complete(true)
        .new(&db);
    assert!(diagnostics(&db, project).is_empty());
    let initial = std::mem::take(&mut *log.lock().unwrap());
    assert_eq!(initial.len(), 2);

    b.set_text(&mut db).to("b = { target = missing }".into());
    let errors = diagnostics(&db, project);
    assert_eq!(errors.len(), 1);
    assert_eq!(&errors[0].location.path, b.path(&db));
    assert_eq!(*log.lock().unwrap(), [initial[1]]);

    b.set_text(&mut db).to("renamed = { target = a }".into());
    let errors = diagnostics(&db, project);
    assert_eq!(errors.len(), 1);
    assert_eq!(&errors[0].location.path, a.path(&db));
}

fn flag_project(db: &dyn salsa::Database, setter: &str) -> Project {
    let files = [
        (
            "common/scripted_triggers/read.txt",
            "reader = { has_country_flag = seen }",
        ),
        (
            "common/scripted_effects/write.txt",
            "writer = { inline_script = outer }",
        ),
        ("common/inline_scripts/outer.txt", "inline_script = inner"),
        ("common/inline_scripts/inner.txt", setter),
    ]
    .map(|(path, text)| File::new(db, path.into(), text.into()));
    Project::builder("mod.pdx".into(), files.to_vec(), pdx_rules::bundled())
        .complete(true)
        .new(db)
}

#[test]
fn reader_edits_reuse_the_project_setters() {
    let (mut db, log) = log_query("value_sets(");
    let project = flag_project(&db, "set_country_flag = seen");
    let reader = project.files(&db)[0];
    let script = project.files(&db)[3];
    assert!(diagnostics(&db, project).is_empty());
    let initial = std::mem::take(&mut *log.lock().unwrap());
    assert_eq!(initial.len(), 1);

    reader
        .set_text(&mut db)
        .to("reader = { has_country_flag = new }".into());
    assert_eq!(diagnostics(&db, project).len(), 1);
    assert!(log.lock().unwrap().is_empty());

    script.set_text(&mut db).to("set_country_flag = new".into());
    assert!(diagnostics(&db, project).is_empty());
    assert_eq!(*log.lock().unwrap(), initial);
}

#[test]
fn renaming_a_nested_script_only_recollects_the_script_and_its_caller() {
    let (mut db, log) = log_query("file_definitions(");
    let project = flag_project(&db, "set_country_flag = seen");
    let script = project.files(&db)[3];
    assert!(diagnostics(&db, project).is_empty());
    let initial = std::mem::take(&mut *log.lock().unwrap());
    assert_eq!(initial.len(), 4);
    for (name, errors) in [("moved", 2), ("inner", 0)] {
        script
            .set_path(&mut db)
            .to(format!("common/inline_scripts/{name}.txt").into());
        assert_eq!(diagnostics(&db, project).len(), errors);
        let rerun = std::mem::take(&mut *log.lock().unwrap());
        assert_eq!(rerun.len(), 2);
        assert!(rerun.contains(&initial[1]));
        assert!(rerun.contains(&initial[3]));
    }
}

#[test]
fn nested_inline_setter_edits_match_a_fresh_project() {
    let mut db = Database::default();
    let project = flag_project(&db, "set_country_flag = seen");
    let script = project.files(&db)[3];
    assert!(diagnostics(&db, project).is_empty());
    for (setter, errors) in [
        ("set_country_flag = seed", 1),
        ("set_planet_flag = seen", 1),
        ("", 1),
        ("set_country_flag = seen", 0),
    ] {
        script.set_text(&mut db).to(setter.into());
        let fresh = Database::default();
        let rebuilt = flag_project(&fresh, setter);
        assert_eq!(diagnostics(&db, project).len(), errors, "{setter}");
        assert_eq!(
            diagnostics(&db, project),
            diagnostics(&fresh, rebuilt),
            "{setter}"
        );
        assert_eq!(
            value_sets(&db, project),
            value_sets(&fresh, rebuilt),
            "{setter}"
        );
    }
}

#[test]
fn field_then_reader_errors_follow_index_order_including_duplicate_ids() {
    let db = Database::default();
    let rules = Rules::load(&[(
        "test.cwt",
        r#"
        types = { type[node] = { path = "game/common/nodes" } }
        node = { target = <node> read = value[flag] }
    "#,
    )])
    .unwrap();
    let a = File::new(
        &db,
        "common/nodes/a.txt".into(),
        "z = { target = z1 read = rz1 } a = { target = a1 read = ra1 }".into(),
    );
    let b = File::new(
        &db,
        "common/nodes/b.txt".into(),
        "a = { target = a2 read = ra2 }".into(),
    );
    let project = Project::builder("mod.pdx".into(), vec![a, b], rules.into())
        .complete(true)
        .new(&db);
    let ids: Vec<_> = diagnostics(&db, project)
        .iter()
        .map(|d| d.arguments[0].clone())
        .collect();
    let expected = ["a1", "a2", "z1", "ra1", "ra2", "rz1"].map(|id| Argument::Id(id.into()));
    assert_eq!(ids, expected);
}

#[test]
fn changing_scope_links_matches_fresh_analysis() {
    fn project(db: &Database, text: &str) -> Project {
        let file = File::new(db, "mod.pdx".into(), text.into());
        Project::new(db, "mod.pdx".into(), vec![file], pdx_rules::bundled())
    }
    let mut db = Database::default();
    let edited = project(&db, "");
    let file = edited.files(&db)[0];
    for (link, count) in [
        ("capital_scope", 1),
        ("root", 0),
        ("capital_scope.owner", 0),
        ("capital_scope", 1),
    ] {
        let text = format!(
            "country_event: event = {{ id = test.1 hide_window = yes is_triggered_only = yes immediate = {{ {link} = {{ set_country_flag = test }} }} }}"
        );
        file.set_text(&mut db).to(text.clone().into());
        let fresh = Database::default();
        let errors = diagnostics(&db, edited);
        assert_eq!(errors, diagnostics(&fresh, project(&fresh, &text)));
        assert_eq!(errors.len(), count, "{errors:?}");
    }
}

#[test]
fn changing_one_caller_reuses_unrelated_event_bodies() {
    let (mut db, log) = log_query("inferred_fields(");
    let action = File::new(
        &db,
        "common/on_actions/test.txt".into(),
        "on_ship_surveyed = { events = { probe.1 probe.2 } }
         on_survey_planet = { events = { } }"
            .into(),
    );
    let mut files = vec![action];
    for id in [1, 2] {
        files.push(File::new(
            &db,
            format!("events/{id}.txt").into(),
            format!("ship_event = {{ id = probe.{id} hide_window = yes is_triggered_only = yes immediate = {{ from = {{ set_country_flag = ok }} }} }}").into(),
        ));
    }
    let p = Project::new(&db, "events/1.txt".into(), files, pdx_rules::bundled());
    assert!(diagnostics(&db, p).is_empty());
    let initial = std::mem::take(&mut *log.lock().unwrap());
    assert_eq!(initial.len(), 2);
    action
        .set_text(&mut db)
        .to("on_ship_surveyed = { events = { probe.2 } }
         on_survey_planet = { events = { probe.1 } }"
            .into());
    let errors = diagnostics(&db, p);
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(errors[0].code, Code::ScopeMismatch);
    assert_eq!(*log.lock().unwrap(), [initial[0]]);
}

#[test]
fn editing_a_script_body_refreshes_transitive_callers_and_matches_a_fresh_engine() {
    use pdx_analysis::{
        ParameterType, facts,
        scope::{ScopeSlot, ScopeType},
        script_signatures,
    };
    fn setup(db: &Database, body: &str) -> (Project, File) {
        let file = |name: &str, text: &str| {
            File::new(
                db,
                format!("common/scripted_effects/{name}.txt").into(),
                text.into(),
            )
        };
        let outer = file("outer", "outer = { middle = { FORWARD = $TECH$ } }");
        let middle = file("middle", "middle = { leaf = { VALUE = $FORWARD$ } }");
        let leaf = file("leaf", body);
        (
            Project::new(
                db,
                "mod.pdx".into(),
                vec![outer, middle, leaf],
                pdx_rules::bundled(),
            ),
            leaf,
        )
    }
    let mut db = Database::default();
    let (project, leaf) = setup(&db, "");
    let tech = "leaf = { add_research_option = $VALUE$ }";
    let technology = ParameterType::Id("technology".into());
    for (text, scope, ty) in [
        (tech, ScopeType::single("country"), technology.clone()),
        (
            "leaf = { set_ship_flag = $VALUE$ }",
            ScopeType::single("ship"),
            ParameterType::Name(["ship_flag".into()].into()),
        ),
        (
            "leaf = { outer = yes }",
            ScopeType::Any,
            ParameterType::Unknown,
        ),
        ("", ScopeType::Unknown, ParameterType::Unknown),
        (tech, ScopeType::single("country"), technology),
    ] {
        leaf.set_text(&mut db).to(text.into());
        let fresh = Database::default();
        let (rebuilt, _) = setup(&fresh, text);
        let signatures = script_signatures(&db, project);
        assert_eq!(signatures, script_signatures(&fresh, rebuilt), "{text}");
        assert_eq!(facts(&db, project), facts(&fresh, rebuilt), "{text}");
        assert_eq!(
            diagnostics(&db, project),
            diagnostics(&fresh, rebuilt),
            "{text}"
        );
        for (name, param) in [("middle", "FORWARD"), ("outer", "TECH")] {
            let signature = &signatures["scripted_effect"][name];
            assert_eq!(signature.scope(ScopeSlot::This), &scope, "{text}");
            assert_eq!(signature.parameters[param].ty, ty, "{text}");
        }
    }
}

#[test]
fn parallel_checks_preserve_diagnostic_order_and_track_subsequent_edits() {
    fn project(db: &Database, text: &str) -> Project {
        let mut files = vec![
            File::new(db, "common/scripted_effects/test.txt".into(), text.into()),
            File::new(
                db,
                "localisation/test_l_english.yml".into(),
                "\u{feff}l_english:\n probe: \"Title\"".into(),
            ),
        ];
        for i in 0..100 {
            files.push(File::new(
                db, format!("events/{i}.txt").into(),
                format!("country_event = {{ id = probe.{i} hide_window = yes is_triggered_only = yes immediate = {{ mark = yes }} trigger = {{ has_technology = tech_{i} }} }}").into(),
            ));
        }
        Project::builder("mod.pdx".into(), files, pdx_rules::bundled())
            .complete(true)
            .new(db)
    }

    let mut db = Database::default();
    let original = "mark = { set_country_flag = seen }";
    let p = project(&db, original);
    let file = p.files(&db)[0];
    for text in [original, "mark = { set_ship_flag = seen }", original] {
        if file.text(&db).as_ref() != text {
            file.set_text(&mut db).to(text.into());
        }
        let fresh = Database::default();
        let expected = diagnostics(&fresh, project(&fresh, text));
        assert_eq!(expected.len(), if text == original { 100 } else { 200 });
        assert_eq!(pdx_analysis::parallel_diagnostics(&db, p), expected);
    }
}

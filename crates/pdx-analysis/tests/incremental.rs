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
    for (name, errors) in [("moved", 1), ("inner", 0)] {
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

use pdx_analysis::{Code, File, Project, Setter, diagnostics, parse};
use std::sync::{Arc, Mutex};

#[salsa::db]
#[derive(Clone)]
struct LoggedDatabase {
    storage: salsa::Storage<Self>,
}

#[salsa::db]
impl salsa::Database for LoggedDatabase {}

#[test]
fn only_the_edited_file_is_parsed_again() {
    let log = Arc::new(Mutex::new(Vec::new()));
    let events = log.clone();
    let mut db = LoggedDatabase {
        storage: salsa::Storage::new(Some(Box::new(move |event| {
            if let salsa::EventKind::WillExecute { database_key } = event.kind
                && format!("{database_key:?}").starts_with("parse_file(")
            {
                events.lock().unwrap().push(database_key);
            }
        }))),
    };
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

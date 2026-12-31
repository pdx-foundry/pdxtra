use pdx_analysis::{Code, Database, File, Project, definitions};
use pdxscript::script::{Mode, parse_syntax};

// Exercise registry metadata independently of each kind's required body fields.
// Golden tests also run the full checker on complete examples.
#[test]
fn bundled_marker_shapes_round_trip_or_report_an_unsupported_kind() {
    let rules = pdx_rules::bundled();
    let db = Database::default();
    for kind in rules.kinds.values() {
        let project = |file| Project::new(&db, "src/mod.pdx".into(), vec![file], rules.clone());
        let source = format!("probe: {} = {{}}", kind.name);
        let marked = project(File::new(&db, "src/mod.pdx".into(), source.into()));
        let before = definitions(&db, marked);
        if kind.paths.is_empty()
            || kind.base_type.is_some()
            || matches!(kind.name_field.as_deref(), Some("" | "-"))
            || kind.root_keys().any(|key| key == "any")
            || kind.name == "event"
        {
            assert!(before.output.is_empty(), "{}", kind.name);
            assert_eq!(before.diagnostics[0].code, Code::InvalidRegistryMarker);
            continue;
        }
        assert!(
            before.diagnostics.is_empty(),
            "{}: {:?}",
            kind.name,
            before.diagnostics
        );
        assert_eq!(before.output.len(), 1, "{}", kind.name);
        let (path, items) = before.output.first_key_value().unwrap();
        assert!(kind.matches_path(path), "{}: {path:?}", kind.name);
        let text = super::render_file(
            items.iter().map(AsRef::as_ref),
            super::ScriptEdits {
                blocks: &Default::default(),
                event_ids: &Default::default(),
                keys: &Default::default(),
                omitted: &Default::default(),
            },
        );
        let parsed = parse_syntax(&text, Mode::Plain);
        assert!(
            parsed.error().is_none() && parsed.diagnostics().is_empty(),
            "{text}"
        );
        let plain = project(File::new(&db, path.clone(), text.as_str().into()));
        let after = definitions(&db, plain);
        let id = before.index[&kind.name].keys().next().unwrap();
        assert!(
            after
                .index
                .get(&kind.name)
                .is_some_and(|ids| ids.contains_key(id)),
            "missing {} '{id}' in {path:?}: {text}",
            kind.name
        );
    }
}

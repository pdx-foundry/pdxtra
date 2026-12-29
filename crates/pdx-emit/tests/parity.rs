//! Compare module diagnostics with a full check of the actual emitted files.
use pdx_analysis::{
    Argument, Code, Database, File, FileInventory, Project, Severity, checked_mod, diagnostics,
};
use pdx_emit::render;
use std::path::Path;

fn project(db: &Database, files: Vec<File>, complete: bool) -> Project {
    let mut inventory = FileInventory::default();
    for file in &files {
        if file.path(db) != Path::new("src/mod.pdx") {
            inventory.insert(file.path(db));
        }
    }
    Project::builder("src/mod.pdx".into(), files, pdx_rules::bundled())
        .inventory(inventory)
        .complete(complete)
        .new(db)
}

#[track_caller]
fn check_output(source: &str, copies: &[(&str, &str)], expected_errors: &[&str]) {
    let db = Database::default();
    let mut files = vec![File::new(&db, "src/mod.pdx".into(), source.into())];
    for &(path, text) in copies {
        files.push(File::new(&db, path.into(), text.into()));
    }
    let module = project(&db, files.clone(), true);
    let before = diagnostics(&db, module);
    // Invalid reference fixtures still need a native counterpart. Only the
    // render step may use reduced checks. Both diagnostic passes are full.
    let checked = checked_mod(&db, module).unwrap_or_else(|| {
        assert!(!expected_errors.is_empty(), "{before:?}");
        checked_mod(&db, project(&db, files, false)).expect("fixture must pass reduced checks")
    });
    let output = render(checked);
    assert!(!output.files.is_empty(), "fixture produced no native files");
    let mut native = Vec::new();
    for path in output.copies {
        let (_, text) = copies.iter().find(|(p, _)| path == Path::new(p)).unwrap();
        native.push(File::new(&db, path, (*text).into()));
    }
    for (path, bytes) in output.files {
        native.push(File::new(
            &db,
            path,
            String::from_utf8(bytes).unwrap().into(),
        ));
    }
    let plain = project(&db, native, true);
    let after = diagnostics(&db, plain);

    // Locations and order change when a module splits into native files.
    // Consume one matching diagnostic at a time so duplicates count.
    let mut unmatched: Vec<_> = before.iter().collect();
    for d in after {
        let Some(index) = unmatched.iter().position(|old| {
            (old.code, old.severity, &old.arguments) == (d.code, d.severity, &d.arguments)
        }) else {
            panic!("new diagnostic after emission: {d:?}\nmodule diagnostics: {before:?}");
        };
        unmatched.swap_remove(index);
    }
    if expected_errors.is_empty() {
        assert!(before.is_empty(), "{before:?}");
        return;
    }
    let mut errors: Vec<_> = before
        .iter()
        .filter(|d| d.severity == Severity::Error)
        .map(|d| {
            assert_eq!(d.code, Code::UnknownReference, "{d:?}");
            let Some(Argument::Id(id)) = d.arguments.first() else {
                panic!("{d:?}")
            };
            id.as_str()
        })
        .collect();
    errors.sort_unstable();
    assert_eq!(errors, expected_errors);
}

#[test]
fn quoted_keys_that_remain_in_native_script_need_translations() {
    let source = r#"
        intro: start_screen_message = { location = 1 trigger = { always = yes } }
        greeting: start_screen_message = { localization = "greeting" location = 2 trigger = { always = yes } }
        study: special_project = { event_scope = country_event }
        GFX_probe: sprite = {}
        parts: component_set = { icon = GFX_probe }
        required: component_set = { required_component_set = yes }
        spiral: galaxy_shape = { name = "Spiral" preview_icon = GFX_probe button_icon = GFX_probe }
        standard: setup_scenario = { supports_shape = spiral }
        fixed: static_galaxy_scenario = {}
        fleet: scripted_effect = { create_random_fleet = { size = 1 ship_designs = { "design_key" } } }
        apply: scripted_effect = { $ACTION$ }
        call: scripted_effect = {
            apply = { ACTION = "custom_tooltip = \"native_key\"" }
            apply = { ACTION = { custom_tooltip = "Inline argument" } }
            custom_tooltip = "Inline text"
        }
    "#;
    let keys = [
        "design_key",
        "fixed",
        "greeting",
        "intro",
        "native_key",
        "parts",
        "standard",
        "study",
    ];
    check_output(source, &[], &keys);
    let mut english = String::from("\u{feff}l_english:\n");
    for key in keys {
        english.push_str(&format!(" {key}: \"Translation\"\n"));
    }
    check_output(
        source,
        &[("localisation/test_l_english.yml", &english)],
        &[],
    );
}

#[test]
fn inline_math_has_the_same_meaning_before_and_after_emission() {
    let source = r"
        test: scripted_trigger = { inline_script = { script = check n = @\[ 1 + 1 ] } }
        grant: scripted_effect = { inline_script = { script = give n = @\[ 1 + 2 ] } }
        score: script_value = { modifier = { inline_script = { script = check n = @\[ 2 + 2 ] } } }
        scripted_trigger written<country>() { inline_script = { script = check n = @\[ 2 + 3 ] } }
    ";
    let copies = [
        ("common/inline_scripts/check.txt", "has_technology = $n$"),
        (
            "common/inline_scripts/give.txt",
            "give_technology = { tech = $n$ }",
        ),
    ];
    check_output(source, &copies, &["2", "3", "4", "5"]);
    check_output(
        r"advance: scripted_effect = { inline_script = { script = stage n = @\[ 1 + 1 ] } }",
        &[("common/inline_scripts/stage.txt", "set_current_stage = $n$")],
        &[],
    );
}

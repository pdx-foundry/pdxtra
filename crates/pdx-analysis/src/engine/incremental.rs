use std::cell::RefCell;

use super::{File, Mode, Parsed, Project, checked_mod, diagnostics, parse_syntax};
use crate::{Database, Setter, definitions};

const ENTRY: &str = "src/mod.pdx";
const RESONANCE: &str = "tech_resonance: technology = { area = physics tier = 1 category = { computing } cost = 2000 weight = 10 }";
const ECHO: &str = "tech_echo: technology = { area = physics tier = 1 category = { computing } cost = 2000 weight = 10 }";
const UNMARKED: &str = "tech_echo = {}";

// Consume the fault once, before constructing the fresh database on this thread.
thread_local! {
    static STALE: RefCell<Option<(File, Parsed)>> = const { RefCell::new(None) };
}

pub(super) fn take_stale_parse(file: File) -> Option<Parsed> {
    STALE.with_borrow_mut(|slot| {
        slot.take_if(|(target, _)| *target == file)
            .map(|(_, tree)| tree)
    })
}

fn project(db: &Database, text: &str) -> (Project, File) {
    let file = File::new(db, ENTRY.into(), text.into());
    (
        Project::new(db, ENTRY.into(), vec![file], pdx_rules::bundled()),
        file,
    )
}

fn compare_edits(edits: &[&str], stale_at: Option<usize>) -> Vec<bool> {
    let mut db = Database::default();
    let (incremental, file) = project(&db, "");
    let mut checked = Vec::new();
    for (i, &text) in edits.iter().enumerate() {
        let step = i + 1;
        if stale_at == Some(step) {
            let old = Parsed::new(file.text(&db).clone(), |text| {
                parse_syntax(text, Mode::Augmented)
            });
            STALE.set(Some((file, old)));
        }
        file.set_text(&mut db).to(text.into());
        let errors = diagnostics(&db, incremental);
        let actual = definitions(&db, incremental);
        let valid = checked_mod(&db, incremental).is_some();
        STALE.with_borrow(|slot| assert!(slot.is_none(), "stale parse was not consumed"));

        let fresh = Database::default();
        let (baseline, _) = project(&fresh, text);
        let expected = definitions(&fresh, baseline);
        assert_eq!(
            errors,
            diagnostics(&fresh, baseline),
            "edit {step}: diagnostics"
        );
        assert_eq!(actual.index, expected.index, "edit {step}: index");
        assert_eq!(actual.output, expected.output, "edit {step}: output plan");
        assert_eq!(
            valid,
            checked_mod(&fresh, baseline).is_some(),
            "edit {step}: CheckedMod"
        );
        if valid {
            assert_eq!(
                checked_mod(&db, incremental).unwrap().output().localization,
                checked_mod(&fresh, baseline).unwrap().output().localization,
                "edit {step}: localization"
            );
        }
        checked.push(valid);
    }
    checked
}

#[test]
fn technology_edits_and_undo_match_fresh_analysis() {
    let checked = compare_edits(&[RESONANCE, ECHO, UNMARKED, ECHO, RESONANCE], None);
    assert_eq!(checked, [true, true, false, true, true]);
}

#[test]
#[should_panic(expected = "edit 2: index")]
fn stale_parse_is_detected_on_rename() {
    compare_edits(&[RESONANCE, ECHO], Some(2));
}

#[test]
fn switching_revisions_and_back_matches_fresh_analysis() {
    let mut db = Database::default();
    let (incremental, _) = project(&db, RESONANCE);
    for rules in [
        pdx_rules::bundled(),
        Default::default(),
        pdx_rules::bundled(),
    ] {
        incremental.set_rules(&mut db).to(rules.clone());
        let fresh = Database::default();
        let file = File::new(&fresh, ENTRY.into(), RESONANCE.into());
        let baseline = Project::new(&fresh, ENTRY.into(), vec![file], rules);
        assert_eq!(diagnostics(&db, incremental), diagnostics(&fresh, baseline));
        assert_eq!(definitions(&db, incremental), definitions(&fresh, baseline));
        assert_eq!(
            checked_mod(&db, incremental).is_some(),
            checked_mod(&fresh, baseline).is_some()
        );
    }
}

#[test]
fn plain_event_edits_match_fresh_analysis() {
    let plain = |db: &Database, text: &str| {
        let file = File::new(db, "events/test.txt".into(), text.into());
        (
            Project::new(db, ENTRY.into(), vec![file], pdx_rules::bundled()),
            file,
        )
    };
    let mut db = Database::default();
    let (project, file) = plain(&db, "");
    for text in [
        "country_event = { id = probe.1 is_triggered_only = yes hide_window = yes }",
        "country_event = { id = }",
        "country_event = { id = probe.2 }",
        "",
    ] {
        file.set_text(&mut db).to(text.into());
        let fresh = Database::default();
        let (baseline, _) = plain(&fresh, text);
        assert_eq!(diagnostics(&db, project), diagnostics(&fresh, baseline));
        assert_eq!(definitions(&db, project), definitions(&fresh, baseline));
    }
}

#[test]
fn adding_and_removing_start_tech_matches_fresh_analysis() {
    let start = "tech_resonance: technology = { area = physics tier = 1 category = { computing } start_tech = yes }";
    assert_eq!(
        compare_edits(&[RESONANCE, start, RESONANCE], None),
        [true; 3]
    );
}

#[test]
fn removing_and_restoring_area_matches_fresh_analysis() {
    let missing = RESONANCE.replace("area = physics ", "");
    assert_eq!(
        compare_edits(&[RESONANCE, &missing, RESONANCE], None),
        [true, false, true]
    );
}

#[test]
fn adding_and_removing_a_texture_matches_fresh_facts() {
    let mut db = Database::default();
    let make = |db: &Database, inventory| {
        let file = File::new(
            db,
            "interface/probe.gfx".into(),
            "spriteTypes = { spriteType = { name = probe texturefile = gfx/probe.dds } }".into(),
        );
        Project::builder(ENTRY.into(), vec![file], pdx_rules::bundled())
            .complete(true)
            .inventory(inventory)
            .new(db)
    };
    let project = make(&db, Default::default());
    for present in [false, true, false] {
        let mut inventory = crate::FileInventory::default();
        inventory.insert("interface/probe.gfx".as_ref());
        if present {
            inventory.insert("gfx/probe.dds".as_ref());
        }
        project.set_inventory(&mut db).to(inventory.clone());
        let fresh = Database::default();
        let baseline = make(&fresh, inventory);
        let actual = crate::facts(&db, project);
        assert_eq!(actual.inventory.contains("gfx/probe.dds"), present);
        assert_eq!(actual.assets["sprite"]["probe"][0].relationships.len(), 1);
        assert_eq!(actual, crate::facts(&fresh, baseline));
        assert_eq!(diagnostics(&db, project).is_empty(), present);
        assert_eq!(diagnostics(&db, project), diagnostics(&fresh, baseline));
    }
}

#[test]
fn declaring_creating_and_removing_a_module_matches_fresh_analysis() {
    let mut db = Database::default();
    let (incremental, entry) = project(&db, "");
    let path = "src/resonance.pdx";
    let declaration = "module = resonance";
    for (text, present, expected) in [
        (declaration, false, Some(crate::Code::MissingModule)),
        (declaration, true, None),
        ("", true, Some(crate::Code::OutsideBuild)),
    ] {
        entry.set_text(&mut db).to(text.into());
        if present && incremental.files(&db).len() == 1 {
            let module = File::new(&db, path.into(), RESONANCE.into());
            incremental.set_files(&mut db).to(vec![entry, module]);
        }
        let mut fresh = Database::default();
        let (baseline, root) = project(&fresh, text);
        if present {
            let module = File::new(&fresh, path.into(), RESONANCE.into());
            baseline.set_files(&mut fresh).to(vec![root, module]);
        }
        let errors = diagnostics(&db, incremental);
        assert_eq!(errors, diagnostics(&fresh, baseline));
        assert_eq!(
            errors.iter().map(|d| d.code).collect::<Vec<_>>(),
            expected.into_iter().collect::<Vec<_>>()
        );
        let items = definitions(&db, incremental);
        assert_eq!(items, definitions(&fresh, baseline));
        assert_eq!(items.output.is_empty(), expected.is_some());
        assert_eq!(items.index.is_empty(), expected.is_some());
        assert_eq!(checked_mod(&db, incremental).is_some(), present);
    }
}

#[test]
fn renaming_a_module_updates_unchanged_children_like_a_fresh_build() {
    fn tree(db: &Database, text: &str) -> (Project, File) {
        let module = File::new(db, "src/story.pdx".into(), text.into());
        let files = vec![
            File::new(db, ENTRY.into(), "module = story".into()),
            module,
            File::new(db, "src/story/tech.pdx".into(), RESONANCE.into()),
        ];
        (
            Project::new(db, ENTRY.into(), files, pdx_rules::bundled()),
            module,
        )
    }

    let mut db = Database::default();
    let (incremental, module) = tree(&db, "");
    for text in [
        "module = tech",
        "module = tech\noutput_name = one",
        "module = tech\noutput_name = two",
        "module = tech\noutput_name = mod",
        "module = tech",
    ] {
        module.set_text(&mut db).to(text.into());
        let fresh = Database::default();
        let (baseline, _) = tree(&fresh, text);
        assert_eq!(diagnostics(&db, incremental), diagnostics(&fresh, baseline));
        assert_eq!(
            definitions(&db, incremental).output,
            definitions(&fresh, baseline).output
        );
    }
}

#[test]
fn inline_text_edits_and_undo_match_fresh_analysis() {
    let inline = r#"notify: scripted_effect = { custom_tooltip = "Hello" }"#;
    let renamed = format!("output_name = story {inline}");
    let key = inline.replace("\"Hello\"", "shared");
    assert_eq!(
        compare_edits(&[inline, &renamed, &key, inline], None),
        [true; 4]
    );
}

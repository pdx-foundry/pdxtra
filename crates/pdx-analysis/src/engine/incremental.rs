use std::cell::RefCell;

use super::{File, Mode, Parsed, Project, checked_mod, diagnostics, parse_syntax};
use crate::{Database, Setter, definitions};

const ENTRY: &str = "src/mod.pdx";
const RESONANCE: &str = "tech_resonance: technology = {}";
const ECHO: &str = "tech_echo: technology = {}";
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

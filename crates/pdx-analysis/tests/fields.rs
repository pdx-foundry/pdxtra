use pdx_analysis::{Argument, Code, Database, Diagnostic, File, Project, Severity, diagnostics};
use pdx_rules::Rules;
use std::sync::Arc;

fn check(path: &str, source: &str, rules: Arc<Rules>) -> Vec<Diagnostic> {
    let db = Database::default();
    let file = File::new(&db, path.into(), source.into());
    let project = Project::new(&db, path.into(), vec![file], rules);
    diagnostics(&db, project).clone()
}

fn technology(fields: &str) -> Vec<Diagnostic> {
    check(
        "mod.pdx",
        &format!("tech_probe: technology = {{ {fields} }}"),
        pdx_rules::bundled(),
    )
}

#[test]
fn empty_technology_in_both_formats() {
    for (path, source) in [
        ("common/technology/test.txt", "# λ\ntech_probe = {}"),
        ("mod.pdx", "# λ\ntech_probe: technology = {}"),
    ] {
        let errors = check(path, source, pdx_rules::bundled());
        assert_eq!(errors.len(), 3, "{errors:?}");
        for (error, field) in errors.iter().zip(["area", "tier", "category"]) {
            assert_eq!(error.code, Code::MissingField);
            assert_eq!(error.severity, Severity::Error);
            assert_eq!(error.arguments, [Argument::FieldName(field.into())]);
            assert_eq!(&source[error.location.range.clone()], "tech_probe");
        }
    }
}

#[test]
fn soft_minimum_and_alternative_cost_forms() {
    let base = "area = physics tier = 1 category = { computing } weight = 10";
    let errors = technology(base);
    assert_eq!(errors.len(), 1);
    assert_eq!(errors[0].severity, Severity::Warning);
    assert_eq!(errors[0].arguments, [Argument::FieldName("cost".into())]);
    for form in ["cost = 1", "cost = { factor = 2 }", "start_tech = yes"] {
        assert!(technology(&format!("{base} {form}")).is_empty());
    }
}

#[test]
fn runtime_fields_only_suppress_local_minima() {
    for dynamic in ["inline_script = x", "[[PARAM] area = physics ]"] {
        assert!(technology(dynamic).is_empty());
        let errors = technology(&format!(
            "{dynamic} bogus = yes prereqfor_desc = {{ foo = {{}} }}"
        ));
        assert_eq!(errors.len(), 2, "{errors:?}");
        assert_eq!(errors[0].code, Code::UnknownField);
        assert_eq!(errors[1].arguments, [Argument::FieldName("title".into())]);
    }
}

fn custom(body: &str, fields: &str) -> Vec<Diagnostic> {
    let rules = Rules::load(&[("test.cwt",&format!("types = {{ type[test] = {{}} }}\nenums = {{ enum[x] = {{ known }} }}\ntest = {{\n{body}\n}}"))]).unwrap();
    check(
        "mod.pdx",
        &format!("a: test = {{ {fields} }}"),
        rules.into(),
    )
}

#[test]
fn computed_keys_match_shapes_after_literals() {
    for key in ["<test>", "enum[x]", "scalar", "enum[x]_hull_mult"] {
        assert!(
            custom(
                &format!("{key} = int\nfixed_hull_mult = int"),
                "fixed_hull_mult = 1 other_hull_mult = 2"
            )
            .is_empty()
        );
    }
    let errors = custom(
        "int = int\nenum[x]_hull_mult = int",
        "-1 = 2 other_hull_mult = 3 other = 4",
    );
    assert_eq!(errors.len(), 1);
    assert_eq!(errors[0].code, Code::UnknownField);
}

#[test]
fn each_excess_key_points_back_to_first_in_same_block() {
    let errors = custom(
        "## severity = warning\n## cardinality = 1..2\nx = int",
        "x = 1 x = 2 x = 3 x = 4",
    );
    assert_eq!(errors.len(), 2);
    for (error, offset) in errors.iter().zip([24, 30]) {
        assert_eq!(error.code, Code::DuplicateField);
        assert_eq!(error.severity, Severity::Warning);
        assert_eq!(error.location.range, offset..offset + 1);
        assert_eq!(error.related[0].range, 12..13);
    }
}

#[test]
fn hidden_triggered_events_do_not_require_titles() {
    let source = "country_event = { id = test.1 is_triggered_only = yes hide_window = yes }";
    assert!(check("events/test.txt", source, pdx_rules::bundled()).is_empty());
}

#[test]
fn absent_selectors_distinguish_traits_and_civics() {
    let db = Database::default();
    let file = File::new(&db,"mod.pdx".into(),"a: trait = {} b: trait = { leader_class = { scientist } } c: civic_or_origin = {} d: civic_or_origin = { is_origin = yes }".into());
    let project = Project::new(&db, "mod.pdx".into(), vec![file], pdx_rules::bundled());
    let index = &pdx_analysis::definitions(&db, project).index;
    assert!(index["trait"]["a"][0].subtypes.contains("species_trait"));
    assert!(!index["trait"]["b"][0].subtypes.contains("species_trait"));
    assert!(index["civic_or_origin"]["c"][0].subtypes.contains("civic"));
    assert!(!index["civic_or_origin"]["d"][0].subtypes.contains("civic"));
}

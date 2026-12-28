use std::path::Path;

use pdx_analysis::{Database, File, Project, checked_mod, definitions, diagnostics};
use pdx_emit::{RenderedMod, render};
use pdxscript::script::{
    Mode, parse_syntax,
    syntax::{Kind, SyntaxNode},
};

fn project(db: &Database, source: &str) -> Project {
    let path = Path::new("src/mod.pdx");
    let file = File::new(db, path.into(), source.into());
    Project::new(db, path.into(), vec![file], pdx_rules::bundled())
}

// Compare all native tokens, including operators, delimiters and literal spellings.
fn tokens(node: SyntaxNode) -> Vec<(Kind, String)> {
    use Kind::*;
    node.descendants_with_tokens()
        .filter_map(|element| element.into_token())
        .filter(|token| {
            !matches!(
                token.kind(),
                Whitespace | Comment | Semicolon | Colon | Name
            )
        })
        .map(|token| (token.kind(), token.text().to_owned()))
        .collect()
}

fn round_trip(source: &str) -> RenderedMod {
    let db = Database::default();
    let project = project(&db, source);
    assert!(
        diagnostics(&db, project).is_empty(),
        "{:?}",
        diagnostics(&db, project)
    );
    let rendered = render(checked_mod(&db, project).unwrap());
    let plan = &definitions(&db, project).output;
    assert_eq!(rendered.files.len(), plan.len());
    for (path, items) in plan {
        let text = str::from_utf8(&rendered.files[path]).unwrap();
        assert!(!text.contains('\r'));
        let parsed = parse_syntax(text, Mode::Plain);
        assert!(
            parsed.error().is_none() && parsed.diagnostics().is_empty(),
            "{text}"
        );
        assert_eq!(
            parsed.root().items().map(tokens).collect::<Vec<_>>(),
            items
                .iter()
                .map(|item| tokens(item.syntax()))
                .collect::<Vec<_>>()
        );
    }
    rendered
}

#[test]
fn technology_matches_golden_bytes() {
    let result = round_trip(
        "tech_resonance: technology = { area = physics tier = 1 category = { computing } cost = 2000 weight = 10 }",
    );
    assert_eq!(
        result.files[Path::new("common/technology/mod.txt")],
        include_bytes!("fixtures/mod.txt")
    );
}

#[test]
fn preserves_order_and_native_values_across_files() {
    let result = round_trip(concat!(
        "z: technology = { # omit\r\n area = physics tier = 1 category = { computing } weight = 1 cost = 10; potential = { num_pops >= +0.10 x = \"# keep\" } }\r\n",
        "country_event: event = { id = test.1 is_triggered_only = yes hide_window = yes immediate = { color = rgb { 1 2 3 } } }\n",
        "a: technology = { [[FLAG] enabled = yes ] potential = {} }",
    ));
    assert_eq!(result.files.len(), 2);
    let text = str::from_utf8(&result.files[Path::new("common/technology/mod.txt")]).unwrap();
    assert!(!text.contains("omit"));
    assert!(
        text.contains(
            "    potential = {\n        num_pops >= +0.10\n        x = \"# keep\"\n    }\n"
        )
    );
}

#[test]
fn warnings_render_as_repaired_plain_script() {
    let db = Database::default();
    let project = project(
        &db,
        "x: technology = { area = physics tier = 1 category = { computing } cost = 2000 weight = 10 potential { cost = 1 }",
    );
    assert!(!diagnostics(&db, project).is_empty());
    let result = render(checked_mod(&db, project).unwrap());
    assert_eq!(
        result.files[Path::new("common/technology/mod.txt")],
        b"x = {\n    area = physics\n    tier = 1\n    category = {\n        computing\n    }\n    cost = 2000\n    weight = 10\n    potential = {\n        cost = 1\n    }\n}\n"
    );
}

#[test]
fn native_variables_stay_in_each_generated_file() {
    let result = round_trip(
        "@n = 2
         probe: technology = { area = physics tier = 1 category = { computing } cost = @n weight = @[ n * 2 ] }
         effect: scripted_effect = { add_influence = @n }",
    );
    assert_eq!(result.files.len(), 2);
    for bytes in result.files.values() {
        let text = str::from_utf8(bytes).unwrap();
        assert!(text.starts_with("@n = 2\n"), "{text}");
        assert_eq!(text.matches("@n").count(), 2);
    }
}

#[test]
fn a_child_cannot_change_its_parents_local_cost() {
    let db = Database::default();
    let tech = |id| {
        format!(
            "{id}: technology = {{ area = physics tier = 1 category = {{ computing }} cost = @cost weight = 10 }}"
        )
    };
    let parent = format!(
        "@cost = 100\n{}\nmodule = echo\n{}",
        tech("before"),
        tech("after")
    );
    let child = format!("@cost = 200\n{}", tech("child"));
    let files = vec![
        File::new(&db, "src/mod.pdx".into(), parent.into()),
        File::new(&db, "src/echo.pdx".into(), child.into()),
    ];
    let p = Project::new(&db, "src/mod.pdx".into(), files, pdx_rules::bundled());
    let rendered = render(checked_mod(&db, p).unwrap());
    let output = str::from_utf8(&rendered.files[Path::new("common/technology/mod.txt")]).unwrap();
    let declarations = output
        .lines()
        .filter(|line| line.starts_with('@') || line.ends_with(" = {") && !line.starts_with(' '))
        .collect::<Vec<_>>();
    assert_eq!(
        declarations,
        [
            "@cost = 100",
            "before = {",
            "@cost = 200",
            "child = {",
            "@cost = 100",
            "after = {"
        ]
    );
}

fn module_costs(parent: &str, child: &str) -> String {
    let db = Database::default();
    let tech = |id| {
        format!(
            "{id}: technology = {{ area = physics tier = 1 category = {{ computing }} cost = @cost weight = 10 }}"
        )
    };
    let files = vec![
        File::new(
            &db,
            "common/scripted_variables/global.txt".into(),
            "@cost = 100".into(),
        ),
        File::new(
            &db,
            "common/inline_scripts/local.txt".into(),
            "@cost = 200".into(),
        ),
        File::new(
            &db,
            "src/mod.pdx".into(),
            format!("{parent}\nmodule = echo\n{}", tech("after")).into(),
        ),
        File::new(
            &db,
            "src/echo.pdx".into(),
            format!("{child}\n{}", tech("child")).into(),
        ),
    ];
    let p = Project::new(&db, "src/mod.pdx".into(), files, pdx_rules::bundled());
    let rendered = render(checked_mod(&db, p).unwrap());
    String::from_utf8(rendered.files[Path::new("common/technology/mod.txt")].clone()).unwrap()
}

#[test]
fn a_child_cannot_shadow_the_global_cost_in_its_parent() {
    let text = module_costs("", "@cost = 200");
    assert!(text.contains("@cost = 100\nafter = {"), "{text}");
}

#[test]
fn an_inline_assignment_shadows_the_parent_only_until_the_child_ends() {
    let text = module_costs("@cost = 150", "inline_script = local");
    assert_eq!(text.matches("inline_script = local").count(), 1);
    assert!(text.contains("@cost = 150\nafter = {"), "{text}");
}

#[test]
fn restoring_a_parent_assignment_does_not_repeat_its_inline_call() {
    let text = module_costs("inline_script = local", "@cost = 300");
    assert_eq!(text.matches("inline_script = local").count(), 1);
    assert!(text.contains("@cost = 200\nafter = {"), "{text}");
}

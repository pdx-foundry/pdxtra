use std::process::Command;

fn lint(dir: &str, status: i32) -> String {
    run(&[dir], status)
}

fn run(args: &[&str], status: i32) -> String {
    let output = Command::new(env!("CARGO_BIN_EXE_cwt-lint"))
        .current_dir("tests")
        .env("GITHUB_ACTIONS", "true")
        .args(args)
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(status), "{output:?}");
    String::from_utf8(output.stdout).unwrap().replace('\\', "/")
}

#[test]
fn valid_range_and_forward_reference() {
    assert!(lint("valid", 0).contains("2 files, 0 errors, 0 warnings"));
}

#[test]
fn missing_reference_only_warns() {
    assert!(lint("missing", 0).contains(
        "::warning file=missing/reference.cwt,line=1::missing/reference.cwt:1: unresolved-reference: enum[missing]"
    ));
}

#[test]
fn reports_all_errors_across_files() {
    let output = lint("invalid", 1);
    for diagnostic in [
        "::error file=invalid/brace.cwt,line=3::invalid/brace.cwt:3: syntax: Unclosed block",
        "::error file=invalid/bad.cwt,line=2::invalid/bad.cwt:2: invalid-expression: sceop[fleet]",
        "::error file=invalid/bad.cwt,line=3::invalid/bad.cwt:3: invalid-expression: int[1...999]",
    ] {
        assert!(output.contains(diagnostic), "{output}");
    }
}

#[test]
fn core_resolves_references_and_warns_only_for_overlapping_declarations() {
    let output = run(&["overlaps", "--core", "core"], 0);
    for (line, message) in [
        (
            1,
            "single_alias[point] already defined at core/shared.cwt:1 (definition differs)",
        ),
        (
            6,
            "type[tint] already defined at core/shared.cwt:6 (identical definition)",
        ),
        (
            10,
            "body of type[tint] already defined at core/shared.cwt:9 (definition differs)",
        ),
    ] {
        assert!(output.contains(&format!("::warning file=overlaps/local.cwt,line={line}::overlaps/local.cwt:{line}: duplicate-declaration: {message}")), "{output}");
    }
    assert!(output.contains("1 files, 0 errors, 3 warnings"), "{output}");
}

#[test]
fn core_does_not_hide_missing_names_or_syntax_errors() {
    assert!(run(&["missing", "--core", "core"], 0).contains("unresolved-reference: enum[missing]"));
    assert!(run(&["invalid", "--core", "core"], 1).contains("3 errors, 0 warnings"));
    run(&["valid", "--core", "absent"], 2);
}

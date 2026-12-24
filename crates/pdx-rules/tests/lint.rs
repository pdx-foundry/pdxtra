use std::process::Command;

fn lint(dir: &str, status: i32) -> String {
    let output = Command::new(env!("CARGO_BIN_EXE_cwt-lint"))
        .current_dir("tests")
        .env("GITHUB_ACTIONS", "true")
        .arg(dir)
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

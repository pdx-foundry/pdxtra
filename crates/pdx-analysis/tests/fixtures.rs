use std::fs;
use std::path::Path;

use pdx_analysis::{Code, syntax_diagnostics};

#[test]
fn diagnostic_pairs() {
    let root = Path::new("tests/fixtures");
    let mut directories = Vec::new();
    for entry in fs::read_dir(root).unwrap() {
        let entry = entry.unwrap();
        if entry.file_type().unwrap().is_dir() {
            directories.push(entry.file_name().into_string().unwrap());
        }
    }

    let mut codes: Vec<_> = Code::ALL.iter().map(|code| code.as_str()).collect();
    codes.sort_unstable();
    directories.sort_unstable();
    assert_eq!(
        directories, codes,
        "fixture directories must match registered codes"
    );

    for code in codes {
        let directory = root.join(code);
        let invalid = directory.join("invalid.txt");
        let diagnostics = syntax_diagnostics(&invalid, &fs::read_to_string(&invalid).unwrap());
        assert!(
            diagnostics.iter().any(|d| d.code.as_str() == code),
            "{code}: {diagnostics:?}"
        );

        let mut actual = Vec::new();
        for diagnostic in diagnostics {
            assert_eq!(diagnostic.location.path, invalid);
            actual.push(format!(
                "{} {:?}",
                diagnostic.code.as_str(),
                diagnostic.location.range
            ));
        }

        let expected = fs::read_to_string(directory.join("expected.txt")).unwrap();
        assert_eq!(actual, expected.lines().collect::<Vec<_>>(), "{code}");

        let valid = directory.join("valid.txt");
        let diagnostics = syntax_diagnostics(&valid, &fs::read_to_string(&valid).unwrap());
        assert!(
            diagnostics.is_empty(),
            "{code} valid input: {diagnostics:?}"
        );
    }
}

#[test]
fn parser_messages_and_repaired_text_stay_out_of_arguments() {
    use pdx_analysis::Severity;
    let path = Path::new("common/probe.txt");
    let errors = syntax_diagnostics(path, "cost =");
    assert_eq!(errors[0].severity, Severity::Error);
    assert!(errors[0].arguments.is_empty());

    let repairs = syntax_diagnostics(path, "probe { } }");
    assert_eq!(repairs.len(), 2);
    assert_eq!(repairs[0].code, Code::OperatorLessEntry);
    assert_eq!(repairs[1].code, Code::StrayClosingBrace);
    for repair in repairs {
        assert_eq!(repair.severity, Severity::Warning);
        assert!(repair.arguments.is_empty());
    }
}

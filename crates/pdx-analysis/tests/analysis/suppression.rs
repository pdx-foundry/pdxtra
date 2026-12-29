use pdx_analysis::{
    Code, Database, File, Project, Severity, checked_mod, diagnostic_report, diagnostics, message,
};
use pdx_rules::Rules;

fn technology(db: &Database, source: &str) -> Project {
    // Reproduce the single-unlock rule even though bundled rules now allow repeats.
    let rules = Rules::load(&[(
        "technology.cwt",
        r#"
        types = { type[technology] = { path = game/common/technology } }
        technology = {
            ## cardinality = 0..1
            prereqfor_desc = {
                custom = {
                    title = scalar
                    desc = scalar
                }
            }
        }
    "#,
    )])
    .unwrap();
    let file = File::new(db, "common/technology/probe.txt".into(), source.into());
    Project::new(db, "src/mod.pdx".into(), vec![file], rules.into())
}

#[test]
fn second_unlock_passes_but_nested_fields_are_still_checked() {
    let db = Database::default();
    let source = r#"tech_probe = {
    prereqfor_desc = { custom = { title = "PROBE_A_TITLE" desc = "PROBE_A_DESC" } }
    # pdx-ignore-next-line duplicate-field -- This block describes the second unlock.
    prereqfor_desc = { custom = { title = "PROBE_B_TITLE" desc = "PROBE_B_DESC" } }
}"#;
    let project = technology(&db, source);
    let report = diagnostic_report(&db, project);
    assert!(report.diagnostics.is_empty(), "{report:?}");
    assert_eq!(report.suppressed, 1);
    assert!(checked_mod(&db, project).is_some());

    let nested = source.replace("desc = \"PROBE_B_DESC\"", "\n title = extra desc = b");
    let project = technology(&db, &nested);
    let report = diagnostic_report(&db, project);
    assert_eq!(report.suppressed, 1);
    assert_eq!(report.diagnostics.len(), 1, "{report:?}");
    let d = &report.diagnostics[0];
    assert_eq!(d.code, Code::DuplicateField);
    assert_eq!(
        d.location.range.start,
        nested.find("title = extra").unwrap()
    );
    assert!(checked_mod(&db, project).is_none());
}

#[test]
fn blank_lines_count_and_only_the_named_code_is_removed() {
    let db = Database::default();
    let source = "tech_probe = {
    # pdx-ignore-next-line unknown-field

    wrong = yes
    # pdx-ignore-next-line unknown-field
    also_wrong = yes prereqfor_desc = {}
}";
    let project = technology(&db, source);
    let report = diagnostic_report(&db, project);
    assert_eq!(report.suppressed, 1);
    let findings = &report.diagnostics;
    assert_eq!(
        findings.iter().map(|d| d.code).collect::<Vec<_>>(),
        [
            Code::UnknownField,
            Code::MissingField,
            Code::UnusedSuppression
        ]
    );
    assert_eq!(
        findings[0].location.range.start,
        source.find("wrong").unwrap()
    );
    assert_eq!(findings[2].location.range.start, source.find('#').unwrap());
    assert_eq!(findings[2].severity, Severity::Warning);
}

#[test]
fn syntax_errors_and_unused_warnings_cannot_be_hidden() {
    let db = Database::default();
    let source = "# pdx-ignore-next-line unused-suppression
# pdx-ignore-next-line duplicate-field
# pdx-ignore-next-line missing-value
tech_probe =";
    let project = technology(&db, source);
    let findings = diagnostics(&db, project);
    assert_eq!(
        findings.iter().map(|d| d.code).collect::<Vec<_>>(),
        [
            Code::MissingValue,
            Code::InvalidSuppression,
            Code::UnusedSuppression,
            Code::InvalidSuppression
        ]
    );
    for (d, name) in [
        (&findings[1], "unused-suppression"),
        (&findings[3], "missing-value"),
    ] {
        assert_eq!(d.severity, Severity::Warning);
        assert!(message(d).contains(name));
    }
    assert!(checked_mod(&db, project).is_none());
}

#[test]
fn only_native_comment_tokens_introduce_directives() {
    let db = Database::default();
    let project = technology(
        &db,
        r##"# example: # pdx-ignore-next-line unknown-field
# pdx-ignore-next-line-extra
tech_probe = { bogus = "# pdx-ignore-next-line unknown-field"
    wrong = yes }
"##,
    );
    let findings = diagnostics(&db, project);
    assert_eq!(
        findings.iter().map(|d| d.code).collect::<Vec<_>>(),
        [Code::UnknownField, Code::UnknownField]
    );
}

#[test]
fn invalid_comments_warn_without_hiding_a_finding() {
    let db = Database::default();
    for (suffix, explanation) in [
        ("", "one diagnostic code"),
        ("-- reason only", "one diagnostic code"),
        ("unknown-field duplicate-field", "one diagnostic code"),
        ("no-such-code", "Unknown diagnostic code 'no-such-code'"),
    ] {
        let source = format!("# pdx-ignore-next-line {suffix}\ntech_probe = {{ bogus = yes }}");
        let project = technology(&db, &source);
        let report = diagnostic_report(&db, project);
        assert_eq!(report.suppressed, 0);
        let [error, warning] = report.diagnostics.as_slice() else {
            panic!("{report:?}")
        };
        assert_eq!(error.code, Code::UnknownField);
        assert_eq!(warning.code, Code::InvalidSuppression);
        assert_eq!(warning.severity, Severity::Warning);
        assert!(message(warning).contains(explanation));
    }
}

#[test]
fn lone_carriage_return_ends_the_target_line() {
    let db = Database::default();
    let source =
        "tech_probe = {\r\n# pdx-ignore-next-line unknown-field\nfirst = yes\rsecond = yes\n}";
    let project = technology(&db, source);
    let report = diagnostic_report(&db, project);
    assert_eq!(report.suppressed, 1);
    let [remaining] = report.diagnostics.as_slice() else {
        panic!("{report:?}")
    };
    assert_eq!(remaining.code, Code::UnknownField);
    assert_eq!(
        remaining.location.range.start,
        source.find("second").unwrap()
    );
}

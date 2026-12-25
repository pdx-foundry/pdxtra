use pdx_localization::{Layer, Problem, read};
use proptest::prelude::*;
use std::path::Path;

const PATH: &str = "localisation/english/echo_l_english_suffix.yml";

#[test]
fn recovers_at_the_next_line_and_preserves_quotes() {
    let source = r#"﻿l_english:
 echo.2.desc:0 "An unfinished transmission
 echo.2.reply:0 "Say the words."
 akx.9545.a:0 ""What will be, was.""
"#;
    let result = read(Path::new(PATH), source);
    assert_eq!(result.diagnostics, [(Problem::MalformedEntry, 15..56)]);
    assert_eq!(result.incomplete.len(), 1);
    assert_eq!(result.incomplete[0].name, "echo.2.desc");
    assert_eq!(result.entries.len(), 2);
    assert_eq!(result.entries[0].text, "Say the words.");
    assert_eq!(result.entries[1].text, r#""What will be, was.""#);
    assert_eq!(result.entries[1].key.layer, Layer::Ordinary);
}

#[test]
fn sections_use_only_the_filename_and_warn_once() {
    let source = "﻿l_english:\na: \"x\"\nl_french:\nb: \"y\"\nl_english:\nc: \"\"";
    let one = read(
        Path::new("localisation/l_french/echo_l_english.yml"),
        source,
    );
    assert_eq!(one.entries.len(), 2);
    assert_eq!(one.entries[1].text, "");
    assert_eq!(one.diagnostics.len(), 2);
    assert!(
        one.diagnostics
            .contains(&(Problem::LanguageMismatch, 21..30))
    );
    let both = read(
        Path::new("localisation/echo_l_french_l_english.yml"),
        source,
    );
    assert_eq!(both.entries.len(), 3);
    assert_eq!(both.entries[1].key.language, "l_french");
    assert_eq!(both.diagnostics, [(Problem::MultipleLanguages, 21..30)]);
}

#[test]
fn missing_mark_preserves_offsets_and_literal_text() {
    let source = "# comment\r\n\tl_english: # header\r\n\tNAME_Jackson's_Planet:12 \" é #$KEY$\\n \" # \"comment\"";
    let result = read(
        Path::new("localisation/replace/sub/a_l_english.yml"),
        source,
    );
    assert_eq!(result.diagnostics, [(Problem::MissingBom, 0..0)]);
    let entry = &result.entries[0];
    assert_eq!(entry.key.layer, Layer::Replacement);
    assert_eq!(entry.text, " é #$KEY$\\n ");
    assert_eq!(&source[entry.text_range.clone()], entry.text);
    assert_eq!(&source[entry.key.range.clone()], "NAME_Jackson's_Planet");
    let (name, range) = entry.references().next().unwrap();
    assert_eq!(name, "KEY");
    assert_eq!(&source[range], name);
}

proptest! {
    #[test]
    fn arbitrary_utf8_is_safe(source in any::<String>()) {
        for input in [&source, &format!("﻿l_english:\n{source}")] {
            let result = read(Path::new(PATH), input);
            for entry in result.entries {
                prop_assert_eq!(&input[entry.text_range], entry.text);
            }
            for (_,range) in result.diagnostics {
                prop_assert!(input.get(range).is_some());
            }
        }
    }
}

#[test]
fn only_complete_entries_supply_text_and_versions_do_not_affect_it() {
    let source = r#"﻿l_english:
bad "missing colon"
invalid:x "not a decimal"
trailing: "text" extra
: "missing key"
l_english: "English"
other:123 "English"
empty:0 ""
"#;
    let result = read(Path::new(PATH), source);
    assert_eq!(result.diagnostics.len(), 4);
    assert_eq!(
        result
            .incomplete
            .iter()
            .map(|key| key.name)
            .collect::<Vec<_>>(),
        ["bad", "invalid", "trailing"]
    );
    assert_eq!(result.entries.len(), 3);
    assert_eq!(result.entries[0].text, result.entries[1].text);
    assert_eq!(result.entries[2].text, "");
    assert_eq!(
        result.entries[2].text_range.start,
        source.rfind('"').unwrap()
    );
}

#[test]
fn partial_language_markers_do_not_supply_keys() {
    for (file, language) in [
        ("demo_l_englishman.yml", "l_english"),
        ("demo_l_braz_por.yml", "l_braz"),
    ] {
        let source = format!("﻿{language}:\nkey: \"x\"");
        let result = read(Path::new(file), &source);
        assert!(result.entries.is_empty());
        assert_eq!(result.diagnostics[0].0, Problem::LanguageMismatch);
    }
}

#[test]
fn escaped_quotes_and_literal_dollars_preserve_later_references() {
    let source = r#"﻿l_english:
bad: "unfinished\"
good: "Costs $5 and uses $KEY$ \" # literal"
"#;
    let result = read(Path::new(PATH), source);
    assert_eq!(result.incomplete[0].name, "bad");
    let entry = &result.entries[0];
    assert!(entry.text.ends_with("# literal"));
    let (name, range) = entry.references().next().unwrap();
    assert_eq!(name, "KEY");
    assert_eq!(&source[range], name);
}

use super::*;
use syntax::{Diagnostic, Kind::*};

#[test]
fn document_contains_the_generated_trees() {
    let document = include_str!("../README.md").replace("\r\n", "\n");
    assert!(document.trim_end().ends_with(examples().trim_end()));
}

fn checked(source: &str, mode: Mode) -> Parse {
    let parse = parse_syntax(source, mode);
    let mut at = 0;
    for token in parse
        .syntax()
        .descendants_with_tokens()
        .filter_map(|element| element.into_token())
    {
        let range = token.text_range();
        assert_eq!(usize::from(range.start()), at);
        at = usize::from(range.end());
        assert!(!token.text().is_empty());
        assert_eq!(token.text(), &source[usize::from(range.start())..at]);
    }
    assert_eq!(at, source.len());
    parse
}

#[test]
fn native_script_has_the_same_tree_in_both_modes() {
    for source in [
        "\u{feff}# !{$ignored}\r\nevent_target:probe = { a != event_target:probe ; }\r\n",
        "energy = $AMOUNT$ x = $A|2$ y = prefix_$V$ z = value:foo|a|b|",
        "key = config.base_cost text = action.1.as\ntrigger = { }",
        r##"name = "a \"#\" and $level and $tech_space_science_1$" value = @\[ A * 2 ]"##,
        "cost = # comment\n 2000 tier = 2 tier = 3",
        "key:kind = yes prefix::word = no as = { }",
        "name = token: tier = 2",
        "name = from as country = { }",
        "actions = { { a = yes } { a = no } }",
    ] {
        let plain = checked(source, Mode::Plain);
        let augmented = checked(source, Mode::Augmented);
        assert!(plain.diagnostics.is_empty(), "{source}");
        assert!(augmented.diagnostics.is_empty(), "{source}");
        assert_eq!(plain.green, augmented.green, "{source}");
    }
}

#[test]
fn trivia_and_native_scalars_have_their_own_leaves() {
    let source = "\u{feff}# comment\r\nevent_target:probe = $AMOUNT$;";
    for mode in [Mode::Plain, Mode::Augmented] {
        let parse = checked(source, mode);
        let tokens = parse
            .syntax()
            .descendants_with_tokens()
            .filter_map(|element| element.into_token())
            .map(|token| token.kind())
            .collect::<Vec<_>>();
        assert_eq!(
            tokens,
            [
                Bom, Comment, Whitespace, Word, Whitespace, Operator, Whitespace, Word, Semicolon
            ]
        );
    }
}

#[test]
fn excess_nesting_keeps_the_remaining_text_without_cascading_errors() {
    let prefix = "x={".repeat(1_000);
    let full = format!("{prefix}{}", "}".repeat(1_000));
    assert!(checked(&full, Mode::Plain).diagnostics.is_empty());

    let overflow = format!("{prefix}{}", "{".repeat(10_000));
    let parse = checked(&overflow, Mode::Plain);
    assert_eq!(
        parse.diagnostics,
        [Diagnostic {
            code: "nesting-limit",
            range: prefix.len()..overflow.len()
        }]
    );
}

#[test]
fn escaped_interpolation_stays_literal() {
    let source = r"key = \!{$a} next = \!{$a}_!{$b}";
    let parse = checked(source, Mode::Augmented);
    let holes = parse
        .syntax()
        .descendants()
        .filter(|n| n.kind() == Interpolation)
        .map(|n| n.to_string())
        .collect::<Vec<_>>();
    assert_eq!(holes, ["!{$b}"]);
}

#[test]
fn only_augmented_mode_recognizes_the_marker() {
    let source = "tech_x: # kind\n technology = { }";
    let children = |mode| {
        checked(source, mode)
            .syntax()
            .children()
            .map(|n| n.kind())
            .collect::<Vec<_>>()
    };
    assert_eq!(children(Mode::Plain), [Scalar, Entry]);
    assert_eq!(children(Mode::Augmented), [Entry]);

    let augmented = checked(source, Mode::Augmented);
    let marker = augmented
        .syntax()
        .descendants()
        .find(|n| n.kind() == RegistryMarker)
        .unwrap();
    assert_eq!(marker.text().to_string(), ": # kind\n technology");
}

#[test]
fn missing_value_keeps_the_next_sibling_and_its_leading_comment() {
    let source = "x = { cost = # comment\r\n  tier = 2 }";
    for mode in [Mode::Plain, Mode::Augmented] {
        let parse = checked(source, mode);
        assert_eq!(
            parse.diagnostics,
            [Diagnostic {
                code: "missing-value",
                range: 11..12
            }]
        );
        let block = parse
            .syntax()
            .descendants()
            .find(|n| n.kind() == Block)
            .unwrap();
        let entries = block
            .children()
            .filter(|n| n.kind() == Entry)
            .map(|n| n.to_string())
            .collect::<Vec<_>>();
        assert_eq!(entries, ["cost =", "tier = 2"]);
    }
}

#[test]
fn even_bad_input_has_an_exact_token_partition() {
    for mode in [Mode::Plain, Mode::Augmented] {
        for source in [
            "",
            "\u{feff}",
            "\u{feff}é = { 🙂 = ;\r\n",
            "a = { b = 1 } } c = 2",
            "# 💡",
            "a = }",
            "x = \"unfinished",
            "x = @[ 2 *",
            "!!{[ \0",
            "cost = ($level * $x)",
        ] {
            checked(source, mode);
        }
        for (_, source) in EXAMPLES {
            checked(source, mode);
        }
    }
}

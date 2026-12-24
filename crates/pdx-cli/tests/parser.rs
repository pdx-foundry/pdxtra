#[test]
fn parses_script_without_game_files() {
    let document = pdxscript::script::parse("limit = { always = yes }", "example.txt").unwrap();

    assert!(document.diagnostics.is_empty());
    assert_eq!(document.items.len(), 1 + 0);
}

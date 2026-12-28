# Diagnostic pairs

Add one directory named after each stable code in `diagnostic_codes!`.

* `invalid.txt` must trigger that code.
* `valid.txt` makes the smallest correction that clears all diagnostics.
* `expected.txt` lists every invalid-input result in report order, one per line, such as `syntax 5..6`. Count UTF-8 bytes from zero and exclude the end offset.

Keep the original bytes. The operator-less entry starts with a UTF-8 BOM.
The stray closing brace follows a CRLF. Git text conversion is disabled for these files.

Run `cargo test -p pdx-analysis --test analysis fixtures::`. Review and commit any expectation changes by hand.

Use the same pair with a `.pdx` extension for augmented syntax. For project
diagnostics use `invalid/` and `valid/` project directories. A missing entry
has range `0..0` at the expected entry path.

A plain project can omit `src/mod.pdx`. Put scripts at game-relative paths
such as `common/technology/probe.txt`. See `tests/projects/plain` for the
matching fixtures.

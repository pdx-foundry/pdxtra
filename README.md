# PDXtra

Run these commands from the workspace root with stable Rust, rustfmt and Clippy.
No game installation is required. Initialize the Stellaris rules submodule
after cloning and update it when the pinned revision changes. The build
embeds the rules so tests and the compiled tool can use them offline.

```sh
git submodule update --init
cargo build --workspace
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
cargo run --bin pdx -- --help
```

GitHub Actions runs the checks on Windows. Run them locally on macOS.

## Check and build a project

```sh
cargo run --bin pdx -- check --project ./my-mod --json
cargo run --bin pdx -- build --project ./my-mod
```

Omit `--project` to search the current directory and its parents for the
nearest `pdx.toml` or `descriptor.mod`. Both commands read `src/mod.pdx`.
Check writes nothing. Build writes generated files to the project's `out/`
directory. Use `--out <dir>` to select another location relative to the
current directory or give an absolute path. The destination must be absent
or empty, including on repeat builds.

Both commands print diagnostics to stderr by default. Use `--json` for one
report on stdout. Ranges are zero-based UTF-8 byte offsets with an exclusive
end. The `complete` field reports whether analysis finished. Exit codes are
0 for success (including warnings), 1 for blocking diagnostics, 2 for invalid
arguments or configuration, 3 for analysis failure and 4 for output failure.

## Use a local pdxscript-rs checkout

The workspace pins the parser to a Git commit. To test changes in both
repositories, add this section to the ignored file `.cargo/config.toml` at the
workspace root. Set `path` to the directory containing the parser's `Cargo.toml`.

```toml
[patch."https://github.com/pdx-foundry/pdxscript-rs"]
pdxscript = { path = "/absolute/path/to/pdxscript-rs" }
```

Run `cargo test --workspace` without `--locked` so Cargo can record the local
source in `Cargo.lock`. Check the path with `cargo tree -p pdx-cli`.

Before committing, remove the patch section and run `cargo test --workspace`
again to restore the Git source. Check `git diff -- Cargo.lock` for any
remaining local changes.

## Check the local corpus

Run `cargo run --locked -p pdx-corpus` to print the Stellaris version and
checksum and each mod's Workshop ID, installed manifest ID and descriptor
version. Ancient Cache of Technologies is a read-only dependency.

The command uses the default Steam library. For another library, set
`STELLARIS_PATH` to its `steamapps/common/Stellaris` directory. The mods
must be installed in the same library. Workspace tests use synthetic files.

The command parses `.txt` files under `common`, `events`, `map`,
`prescripted_countries` and `unchecked_defines` for vanilla and the four
checked mods. It checks that each lossless tree reproduces the original bytes,
including comments and whitespace. For files accepted by the previous parser,
it compares both complete owned documents, including repairs and spans.
The baseline records invalid UTF-8 and byte differences at the first differing
line, and document differences at line 1. The command reports lossless parse
time per input, total elapsed time and peak memory. If an identity differs,
it reports `inputs changed` and skips comparison for that input. New, missing
or unclassified diagnostics fail the check.

Run `cargo run --locked -p pdx-corpus -- --write-baseline` to regenerate
`crates/pdx-corpus/baselines/*.json`. Set `PDX_BASELINE_DIR` to use another
directory for both commands. Matching rows retain their reviews. For each
new row, replace the null class with `input-defect`, `rule-defect` (set
`link` to the upstream GitHub pull request) or `tool-defect` (link the Linear
issue). Keep source and localized text out of the files. Run the check again
and obtain owner approval for each added row before merge. Keep input updates
separate from code changes and regenerate them with the unchanged tool.

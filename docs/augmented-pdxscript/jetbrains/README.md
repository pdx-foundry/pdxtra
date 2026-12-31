# JetBrains attachment beside Paradox Language Support

[PDX-195](https://linear.app/yeager-j/issue/PDX-195) tests the open question in
[PDX-22](https://linear.app/yeager-j/issue/PDX-22) after the [client survey](../research/06-editor-attachment.md).

The original experiment showed that IDEA sends unsaved edits to
`pdx-lsp` even when Paradox Language Support (PLS) owns
`events/legacy.txt`. The [JetBrains plugin](../../../editors/jetbrains/README.md)
now handles every run. The probe opens files, edits documents and records
which plugin owns each file. Only PDXtra starts the language server.

The compiler selects the project files. IntelliJ uses PDXtra's native
parser for `.pdx` and for selected plain scripts without another language
plugin. PLS keeps its own file types. The relay records both directions of
the protocol so the test can distinguish compiler diagnostics from PLS
inspections.

## Repeat on Apple silicon

Run on macOS with [IntelliJ IDEA 2026.1.4](https://download.jetbrains.com/idea/idea-2026.1.4-aarch64.dmg)
(IU-261.26222.65, bundled JBR 25.0.3), [PLS 2.2.0](https://plugins.jetbrains.com/files/16825/1098370/Paradox-Language-Support-2.2.0.zip)
(`icu.windea.pls`, update 1098370) and a graphical session. Copy the app from the disk image and
set IDEA to that copy. Run from the repository root with Python 3.9+.

```sh
git submodule update --init
cargo build --locked -p pdx-cli -p pdx-lsp
IDEA="/Applications/IntelliJ IDEA.app"
probe=docs/augmented-pdxscript/jetbrains
pls=$(mktemp)
curl -fsSL https://plugins.jetbrains.com/files/16825/1098370/Paradox-Language-Support-2.2.0.zip -o "$pls"
echo "7c33109a906b35cb7c2fbf5b7a22ded09db3500239d39e64405b43c319699244  $pls" | shasum -a 256 -c -
for layout in descriptor mixed; do
  for plain in true false; do
    python3 -B "$probe/run.py" "$IDEA" "$layout" "$plain"
    python3 -B "$probe/run.py" "$IDEA" "$layout" "$plain" "$pls"
  done
done
```

Each invocation prints a new temporary directory. It compiles PDXtra and the probe
with the bundled Java compiler, trusts the generated mod in a private
profile, and launches one IDE process with separate config, system, plugin
and log directories. Leave the IDE alone until it exits to avoid autosave.
Inspect `open.log`, `break.log`, `restore.log`, `wire.jsonl`, `console` and `log/idea.log` there. Remove the directory after review.

Both fixtures have `descriptor.mod`. Mixed adds `src/mod.pdx`.
`pdx build --reduced` creates the output before IDEA starts. The probe opens
all files, deletes the last non-whitespace character in each document,
then inserts it again. Each phase waits up to 30 seconds for the expected diagnostic versions.
With no selected files, each phase observes three seconds of inactivity.
The runner checks the bytes on disk after each phase. The relay gives
the server an isolated home and a missing game path for reduced checks.
It copies standard input and output unchanged.

## Observations

| File | IDEA alone | With PLS | Deleted | PDXtra code at version 1 |
| --- | --- | --- | --- | --- |
| `events/legacy.txt` | Plain text | Paradox Script | `}` | `unclosed-at-eof` |
| `interface/probe.gfx` | Plain text | Paradox Script | `}` | `unclosed-at-eof` |
| `localisation/test_l_english.yml` | YAML | Paradox Localisation | `"` | `malformed-localization-entry` |
| `src/mod.pdx` | PDXtra | PDXtra | `}` | `unclosed-at-eof` |
| `credits.txt` | Plain text | Plain text | `s` | No attachment |
| `out/events/legacy.txt` | Plain text | Paradox Script | `}` | No attachment |

For every attached file, IDEA sent `didOpen` at version 0 and two ranged
`didChange` notifications at versions 1 and 2. The server published an
empty list, the error above, then an empty list. For example, the event
deletion covered line 0, columns 74–75. The restore inserted `}` at 74.
The IDE reported dirty documents during the deletion and no file type
changed. Neither control produced an open, change or diagnostic.

| Project | Plain files | IDEA alone | With PLS | Attached files |
| --- | --- | --- | --- | --- |
| Mixed | On | Pass | Pass | Script, asset, localization, `.pdx` |
| Mixed | Off | Pass | Pass | Only `.pdx` |
| Descriptor only | On | Pass | Pass | Script, asset, localization |
| Descriptor only | Off | Pass | Pass | None. The server starts without opening documents. |

The test checks delivery over the protocol and the editor's choice of
lexer and language. It does not check how the IDE displays duplicate
messages. See [Verify in IDEA](../../../editors/jetbrains/README.md#verify-in-idea)
for the editing, navigation and documentation tests.

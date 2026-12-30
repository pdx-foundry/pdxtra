# PDXtra for VS Code

[Run the extension from the repository](../README.md#run-the-vs-code-extension-from-the-repository).

Open a folder with `descriptor.mod`, `pdx.toml` or a `.pdx` file. The server
checks unsaved edits in plain scripts, localization and asset scripts.
Diagnostics appear in the editor and the Problems panel.

PDXtra supplies semantic colors for names, parameters and localization
keys in analyzed files. VS Code uses the current theme and the
`editor.semanticHighlighting.enabled` setting. Set it to `false` to keep
only syntax colors.

Use **Quick Fix** (Ctrl+.) on a diagnostic to correct a field name, insert a
required field with a single known value, or add a missing UTF-8 byte-order
mark to a localization file. PDXtra edits the open document. Save it when
you are ready. If several values or targets are possible, choose one yourself.

Hover over a command to see its current scope. Run **PDXtra: Toggle Scope
Hints** in the Command Palette to show or hide known scopes after opening
braces. Hints start off in each window and respect VS Code’s inlay hint controls.

Use **Outline** or **Go to Symbol in Editor** to list declarations in the
current file. **Go to Symbol in Workspace** searches the selected project
by any part of a name, ignoring case. It shows the game kind so you can
tell a country flag from a planet flag with the same name. Select a result
to open its source, including declarations from active inline scripts.

Use **Find All References** (Shift+F12) on a declaration or use to find
reads, writes and calls in project files, including unsaved edits. A country
flag and a planet flag with the same name have separate results. Repeated
expansions show each source location once. Results can be incomplete when
files have errors or dependencies are unavailable.

Use **Rename Symbol** (F2) on a declaration or use to change a project ID.
For example, renaming a country flag updates its setters and readers and
leaves a planet flag with the same name alone. Rename needs full checks
and access to unsaved edits in all project sources. If a use is ambiguous
or read-only, PDXtra explains why it cannot make the change.

Use **Go to Definition** (F12) on a reference to open its source.
PDXtra uses unsaved edits and shows all matching destinations,
including translations in different languages. Definitions from the installed
game and named path or Workshop mods open in read-only tabs. You can search
and copy the text. Use F12 again after a reload to open the current version.

PDXtra selects **PDXScript** for project scripts and assets that open as
**Plain Text**. It keeps YAML for localization and respects language modes
set by other extensions. If you change the language mode by hand, your
choice stays in effect while the document is open.

If CWTools is active, PDXtra asks once per workspace. **Keep Both** lets
both extensions report problems. **Turn Off PDXtra for Plain Game Files**
keeps PDXtra diagnostics and document sync for `.pdx` and `pdx.toml`.
Go to Definition and Find All References stay available in `.pdx` files.
Change **PDXtra › Plain Game Files** (`pdxtra.plainGameFiles`) at any time
to change that choice. Turning it off returns scripts that PDXtra highlighted
automatically to Plain Text. The server restarts automatically. PDXtra
never changes CWTools settings.

Both editor clients can load [the TextMate grammar](syntaxes/pdxtra.tmLanguage.json)
as `source.pdxtra`. The VS Code manifest associates `pdxtra` with `.pdx`
even without a server. The `pdxscript` language has no file associations.
Automatic selection uses the files registered by the server.

The [linked pd icons](icons/) identify `.pdx` files in both editors. VS Code
file icon themes can override language icons. JetBrains uses the same
file ownership check for the icon and syntax highlighting.

After building `pdx-lsp`, run the tests with Node.js 24 and Python 3.9 or
later from this directory. Use the default Cargo target directory or set
`CARGO_TARGET_DIR` to its absolute path.
The integration test runs on macOS and Linux. It downloads VS Code and opens a temporary mod in an
isolated profile. On a headless Linux machine use `xvfb-run -a npm test`.

```sh
npm ci
npm run build
npm test
```

The tests use VS Code 1.109.5. They open the [shared editor projects](../README.md#build-and-test-pdxtra)
and test unsaved edits and undo in scripts, localization and assets. A separate
profile requests a missing rule revision from a local server. Both editors
check the same unique and ambiguous spelling corrections with those rules.

Run only the grammar tests with `node --test test/grammar.test.mjs`.
After an intentional change, run `node --test --test-update-snapshots test/grammar.test.mjs` and
review the diff. Each snapshot line corresponds to a source line. Brackets
show scopes from outermost to innermost, omitting `source.pdxtra` and the
`.pdxtra` suffix.

To inspect the examples in VS Code, run this from the repository root.

```sh
code --extensionDevelopmentPath="$PWD/editors" docs/augmented-pdxscript/*.pdx
```

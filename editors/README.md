# PDXtra for VS Code

[Run the extension from the repository](../README.md#run-the-vs-code-extension-from-the-repository).

Open a folder with `descriptor.mod`, `pdx.toml` or a `.pdx` file. The server
checks unsaved edits in plain scripts, localization and asset scripts.
Diagnostics appear in the editor and the Problems panel.

In a `.pdx` file, type `scripted_tr` and accept `scripted_trigger`. Use Tab
to move from the name to the parameters and body. Type `tech_a:` and
choose `technology` to start a technology. Use **Trigger Suggest** to
reopen the list. The editor pairs braces and indents new lines using
your language settings.

PDXtra uses [semantic colors](#semantic-colors) from the current theme.
Set `editor.semanticHighlighting.enabled` to `false` to keep only syntax colors.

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

VS Code loads [the TextMate grammar](syntaxes/pdxtra.tmLanguage.json)
as `source.pdxtra`. Its manifest associates `pdxtra` with `.pdx`
even without a server. The `pdxscript` language has no file associations.
Automatic selection uses the files registered by the server.

The [JetBrains plugin](jetbrains/README.md) provides a native parser, formatter
and references. It also applies the game-script dialect to Plain Text files
selected by the compiler. Other language plugins keep their file associations.

The [linked pd icons](icons/) identify `.pdx` files in both editors. VS Code
file icon themes can override language icons. JetBrains uses the same
file ownership check for the icon and syntax highlighting.

## Semantic colors

The compiler identifies each name by its use. For example, `country_event`
is a type at the top level and an effect inside `immediate`. In
`event_target:friend.owner`, the saved target `friend` has a separate
style from the scope links. In a `.pdx` file, `title = title_key` refers
to a localization key and `title = "title_key"` supplies inline text.

| Role | VS Code selector | Standard type |
| --- | --- | --- |
| Game ID | `pdxGameId` | `type` |
| Trigger | `pdxTrigger` | `function` |
| Effect | `pdxEffect` | `function` |
| Modifier | `pdxModifier` | `property` |
| Scope slot such as `FROM` | `pdxScopeSlot` | `keyword` |
| Scope link such as `owner` | `pdxScopeLink` | `namespace` |
| Saved event target | `pdxEventTarget` | `variable` |
| Flag | `pdxFlag` | `variable` |
| Scripted variable such as `@cost` | `pdxScriptedVariable` | `variable` |
| Localization key | `pdxLocalization` | `enumMember` |

Each selector inherits the theme's rules for its standard type. The
[extension manifest](package.json) also maps each selector to TextMate
scopes. Fields, parameters, enum values, runtime variables, types and
namespaces use the standard selectors `property`, `parameter`, `enumMember`,
`variable`, `type` and `namespace`.

Use **Developer: Inspect Editor Tokens and Scopes** to see the role under
the cursor. For example, add this to `settings.json` to make triggers bold
and underline game ID declarations while keeping the theme's colors.

```json
{
  "editor.semanticTokenColorCustomizations": {
    "rules": {
      "pdxTrigger": { "bold": true },
      "pdxGameId.declaration": { "underline": true }
    }
  }
}
```

## Run the tests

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

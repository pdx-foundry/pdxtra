# PDXtra for VS Code

[Run the extension from the repository](../README.md#run-the-vs-code-extension-from-the-repository).

Open a folder with `descriptor.mod`, `pdx.toml` or a `.pdx` file. The server
checks unsaved edits in plain scripts, localization and asset scripts. It
selects the files by path, so each file keeps its existing language mode.
Diagnostics appear in the editor and the Problems panel.

If CWTools is active, PDXtra asks once per workspace. **Keep Both** lets
both extensions report problems. **Turn Off PDXtra for Plain Game Files**
keeps PDXtra diagnostics and document sync for `.pdx` and `pdx.toml`.
Change **PDXtra › Plain Game Files** (`pdxtra.plainGameFiles`) at any time
to change that choice. The server restarts automatically. PDXtra never
changes CWTools settings.

Both editor clients can load [the TextMate grammar](syntaxes/pdxtra.tmLanguage.json)
as `source.pdxtra`. The VS Code manifest registers the language id `pdxtra` for
`.pdx` only. Syntax highlighting needs no language server.

After building `pdx-lsp`, run the tests with Node.js 24 from this directory.
The integration test runs on macOS and Linux. It downloads VS Code and opens a temporary mod in an
isolated profile. On a headless Linux machine use `xvfb-run -a npm test`.

```sh
npm ci
npm run build
npm test
```

Run only the grammar tests with `node --test test/grammar.test.mjs`.
After an intentional change, run `node --test --test-update-snapshots test/grammar.test.mjs` and
review the diff. Each snapshot line corresponds to a source line. Brackets
show scopes from outermost to innermost, omitting `source.pdxtra` and the
`.pdxtra` suffix.

To inspect the examples in VS Code, run this from the repository root.

```sh
code --extensionDevelopmentPath="$PWD/editors" docs/augmented-pdxscript/*.pdx
```

# PDXtra for VS Code

[Run the extension from the repository](../README.md#run-the-vs-code-extension-from-the-repository).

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

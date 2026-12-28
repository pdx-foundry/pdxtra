# PDXtra syntax highlighting

Both editor clients can load [the TextMate grammar](syntaxes/pdxtra.tmLanguage.json)
as `source.pdxtra`. The VS Code manifest registers the language id `pdxtra` for
`.pdx` only. Syntax highlighting needs no language server.

Run the scope tests and example snapshots with Node.js 24 from this directory.

```sh
npm ci
npm test
```

After an intentional change, run `node --test --test-update-snapshots` and
review the diff. Each snapshot line corresponds to a source line. Brackets
show scopes from outermost to innermost, omitting `source.pdxtra` and the
`.pdxtra` suffix.

To inspect the examples in VS Code, run this from the repository root.

```sh
code --extensionDevelopmentPath="$PWD/editors" docs/augmented-pdxscript/*.pdx
```

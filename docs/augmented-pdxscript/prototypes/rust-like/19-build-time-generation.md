# Build-time generation

Historical draft. See the [current map](https://linear.app/yeager-j/issue/PDX-1/map-augmented-pdxscript).

## Question

Does the first version of the language have a build-time generation layer, and if it does, what is in it?

In the pdx-ts SDK, TypeScript itself does this work: loops that make a family of definitions, helper functions, data tables, and build variants. The new language has no host language, so each of these needs a deliberate decision. "None in the first version" is a permitted result.

Decide:

- Which cases must be possible: a ladder of related definitions, a cross-product from a table, shared constants and calculations, build variants (for example a debug build).
- For each case, if a native PDXScript mechanism is sufficient.
- If a layer is added: its form (templates with parameters, a `for` construct over a list, compile-time constants and math), and how the author sees the difference between "runs at build time" and "runs in the game".
- How generated definitions get their ids and their text.
- How the language server shows generated content (go to definition, errors inside a template).

Inputs: [What PDXScript already provides for reuse and generation](https://linear.app/yeager-j/issue/PDX-7/what-pdxscript-already-provides-for-reuse-and-generation), [How a feature looks in the augmented language](https://linear.app/yeager-j/issue/PDX-8/how-a-feature-looks-in-the-augmented-language), and the SDK guide `guides/advantages-of-typescript.mdx`.

## Answer

Include build-time generation in the first release. A technology ladder is one use of general loops and variables. Other supported uses include making event options from combinations of table rows, sharing cost calculations and names, and selecting debug-only content. Native inline scripts can share a body but require a call for each instance. Native constants and inline math cover simple costs. Generating a family of entries, computing localized names, and selecting build variants need compiler support. Gameplay loops, variables, triggers, and effects retain their Stellaris meaning.

### Writing a generator

- A one-off `build! { ... }` block and a named `macro!` use the same body syntax. Extracting a block into a macro changes its header and makes its inputs parameters. A call such as `technology_ladder!(...)` emits entries at the call site. Each call has its own variables and receives its inputs explicitly.
- `emit { ... }` writes PDXScript entries in place. Inside it, `$(...)` supplies a computed value, including in a key position. An ordinary identifier keeps its PDXScript meaning. The surrounding context determines which entries are valid.
- A `for` loop visits a finite range or list in order. Loops can nest. A build-time variable can be reassigned, so a ladder can start `previous` at its foundation, emit a technology with `prerequisites = { $(previous) }`, then set `previous = id`. Increasing the level count by one emits one more upgrade linked to its predecessor. Build-time control flow includes `if`. Recursive calls and build-time `while` are deferred.
- An `fn` helper returns a value. For example, `scaled_cost(base, level)` can supply a cost inside `emit`. A table can hold rows with named fields. Two nested loops over programs and grants can emit one event option per pair. The option's trigger runs during play.
- Macros, helpers, and record types are local to their module by default. Mark a declaration `pub` to share it. Another module can call `common::technology_ladder!(...)` without an import. The macro can use private helpers in its defining module. Generated entries belong to the calling module.

### Types, ids, and text

- Infer local variable types and allow annotations. Functions and macros declare their parameter types. For `programs: list<Program>`, a row such as `Program { title: "Observatory", tech: pdx(tech_grant_observatory_1) }` supplies the fields directly. Check field names, required fields, and their types at that row. In `for program in programs`, infer `Program` for the loop variable. See [Build-time expression grammar](29-build-time-expression-grammar.md).
- Distinguish game ids by kind, including `id<technology>` and `id<resource>`. A computed token such as `pdx($(prefix)_$(level))` can supply a definition key or initialize a typed id. See [Build-time type rules](30-build-time-type-rules.md). Collect the emitted definitions for the selected build before checking references, including forward references from handwritten source.
- In a localization field, a computed `string` supplies inline text. A token or `localization_key` refers to an existing key. Apply the usual key derivation and translation rules. [Localization next to the definition](https://linear.app/yeager-j/issue/PDX-19/localization-next-to-the-definition)

### Build settings and editor behavior

- Each author-named `[build.<name>]` table in `pdx.toml` introduces a read-only record named `<name>`. For example, `[build.config]` can supply `config.base_cost`, and `[build.feature_flags]` can supply `feature_flags.debug_events`. Infer field types from the TOML defaults. Report unknown fields and same-scope name collisions. The compiler and editor use the same defaults and explicit overrides.
- Check names, fields, and types in both branches of a build-time `if`. Check the existence of generated game ids against the selected build. An event and its on-action entry can both be debug-only.
- Go to definition on a generated id opens the macro call that produced it. Offer the definition in the macro body as a second target and show the iteration value. For a bad input, mark the argument or table cell the author can fix and link to its use. For a mistake in the macro body, mark the source once across expansions.

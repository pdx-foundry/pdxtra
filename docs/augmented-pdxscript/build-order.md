# Build order

This is the order in which to build PDXtra. It comes from the decisions on the [Wayfinder Map](https://linear.app/yeager-j/project/wayfinder-map-dd74974e20c2). Each step has an exit test. Before the first release, a step is done when its exit test passes and no baseline row is unclassified. See [Quality gates for the tool](https://linear.app/yeager-j/issue/PDX-49/quality-gates-for-the-tool).

## Steps

| # | Step | Contents | Done when |
| -- | -- | -- | -- |
| 1 | Workspace and corpus harness | The crates from [Engine architecture shared by the compiler and the language server](https://linear.app/yeager-j/issue/PDX-25/engine-architecture-shared-by-the-compiler-and-the-language-server). The local corpus command. The baseline format with a class on each row. The convention of an invalid fixture with its nearest valid fixture. | The local command compares diagnostics for vanilla and the four mods with the baseline. Hosted CI runs the fixtures on macOS and Windows. |
| 2 | Lossless parser, plain mode | `pdxscript-rs` gives a `rowan` tree that keeps comments, whitespace and errors. | Each vanilla file gives its original bytes back. An unfinished `cost =` keeps the `tier = 2` after it. |
| 3 | Thin end-to-end slice | The registry marker in augmented mode. Registry kinds and output directories from the rule data. Salsa inputs, parse, expansion that changes nothing but gives each item an origin record, index, output plan, `CheckedMod`, render, `pdx check` and `pdx build` into an empty directory. | A valid technology in `src/mod.pdx` builds. A definition with no registry marker fails and writes nothing. After each edit in a sequence, the diagnostics, source ranges and output plan equal those of a fresh engine. |
| 4 | Rule model and field checks | `pdx-rules` reads the Paradox Language Support dialect. Kinds of plain files and definitions. Subtypes, cardinality and value forms. Trigger, effect and modifier blocks through aliases. Selection of a rule pin. Plain game files in `pdx check`. | The rules load in full, or are rejected with a location. Vanilla field diagnostics match the baseline. A technology with no fields fails. |
| 5 | Index and references | Expansion of native inline scripts. The facts of vanilla and of dependencies. The index of the full project. Complex enums, scripted variables and inline math. Registry ids, event ids, scripted trigger and effect names, localization keys and flags by kind. The localization reader. Seeded mutations for references. | Reference diagnostics match the baseline on the corpus. Each mutation gives exactly one new diagnostic. |
| 6 | Scopes and scripted parameter inference | The scope model, script signatures, saved event targets, and the reference checks that need a script parameter. Seeded mutations for scopes. | Scope diagnostics match the baseline. Inference coverage and verification coverage are reported separately for the current game version. |
| 7 | Libraries | The `.pdxlib` format, writer, validator and loader. The library and the compiler dependencies of a project in `pdx.toml`. A bundled library. `pdx library stellaris` and `pdx library dependency`. Asset relationships and asset checks. `pdx install`. A 4.5 library made from the 4.5.4 beta branch. | A check against the library equals a check against the game files. The compiler works with no game installed. Only the harness and the library generator read game files. |
| 8 | Thin language server and VS Code client | `pdx-lsp` with unsaved documents, cancellation and stale results. Live diagnostics. Quick fixes for a missing pin. The TextMate grammar. | The agreement test, the position test and the scripted sessions pass. |
| 9 | Authoring features | Modules and output names, pass-through of existing mod files, registry markers, localization next to the definition, flag and event target declarations, scripted trigger and effect declarations, event scope contracts, on-action wiring, scope casts, suppressions and rule overrides. | Each feature has fixtures, and its emitted script matches golden output. |
| 10 | Basic expansion | Macro declarations, calls, labels, names and visibility, `for!`, `if!` and build settings. | `study!` from [Eleven Seconds Early](echo.pdx), a loop over a list and a build condition expand correctly. An error marks the argument that the author can correct. |
| 11 | Types and evaluation | Type annotations, inference, records, entries blocks, arithmetic, interpolation and script blocks as arguments. | [Research grants](research-grants.pdx) and [A Signal in the Dust](mapped-event-options.pdx) match golden output. |
| 12 | Recursion and execution limits | Recursive calls, a maximum call depth and limits on total work and output. | The full `ladder!` in [Eleven Seconds Early](echo.pdx) emits three technologies and matches golden output. A call that never stops gives a diagnostic with a call trace. |
| 13 | Remaining commands | Ownership records and safe writing, `pdx deploy`, `pdx clean`, `--watch` and `pdx trace`. | Each configuration error has a fixture project that asserts the exit code, the JSON output and an unchanged destination. |
| 14 | Remaining editor features and the JetBrains plugin | Feature groups 2 to 5 from [Language server features for the first version](https://linear.app/yeager-j/issue/PDX-28/language-server-features-for-the-first-version), in that order. | All five feature groups work in the two editors. |
| 15 | Release | Installers, `pdx update`, the marketplaces, the first published library revision, documentation, the agent authoring skill and the tested MCP bridge. | The release gates pass: zero error-level rows of class tool defect or rule defect, a game load by hand, two verified minor versions and a release record. |

## Tickets

The tickets are in the [v1](https://linear.app/yeager-j/project/v1-2f7e20a8a21d) project in Linear. Each step is a milestone, M1 to M15. One ticket is one pull request with its own acceptance criteria. Blocking relations give the order.

Only M1 to M7 have tickets. Write the tickets for a later milestone when the milestone before it is done, because its results change how the work is divided.

## Parallel tracks

Steps 1 to 7 are in sequence. After step 7, three tracks can run in parallel.

- **Language:** steps 9, 10, 11 and 12.
- **Editor:** steps 8 and 14.
- **Commands:** step 13. `pdx trace` for a macro needs step 10, and for a recursive macro needs step 12.

## Reasons for the order

- **Rules and scopes before the added language.** Each added feature emits plain script, and the same rule and scope engine checks it where it is placed. The project also gets a useful checker for plain PDXScript early, and vanilla is a free test corpus.
- **Thin slice before the rules.** It fixes the parts that are expensive to add later: Salsa inputs, an origin record on each item and the `CheckedMod` boundary.
- **Libraries after scopes.** The library generator needs inferred script signatures, so it uses the analysis.
- **Asset checks with the libraries.** The format is proven only when a check uses the asset relationships. A gap found later would force a new format version.
- **`pdx install` before the language server.** The quick fix for a missing pin needs the download operation. The rule download is real at step 7. The library download uses a local fixture until step 15 publishes the first revision.
- **Incremental tests from step 3.** The test against a fresh engine needs no editor. Step 8 then proves only unsaved documents, cancellation and stale results.

## Where each quality gate starts

| Gate | Starts at step |
| -- | -- |
| Harness, baseline with classes, fixture pairs, hosted CI on two platforms | 1 |
| Incremental results against a fresh engine | 3 |
| Seeded mutations | 5 |
| Agreement test, position test, scripted sessions | 8 |
| Golden output for the three example mods | 10 to 12 |
| Fixture projects for configuration errors | 13 |
| Benchmark comparison, game load by hand, release record | 15 |

## Open points

The checks do not report what the tool cannot decide. These points are open after the tickets for step 7:

- **The contents of a library.** [Contents of a library in format version 1](https://linear.app/yeager-j/issue/PDX-141) must decide which facts a library can hold, and what a mod gets for an inline script of vanilla. A library holds no script text, so a call from a mod to an inline script of vanilla cannot be expanded: 603 calls in Gigastructural Engineering, 398 in Ancient Cache of Technologies: Override and 309 in Acquisition of Technology. This decision blocks the library format.
- **Facts that the library format does not list.** Step 5 needs flag names and the names of scripted variables with the form of their values. Step 6 needs name templates of scripted triggers and effects. [Saved event targets](https://linear.app/yeager-j/issue/PDX-132/type-saved-event-targets-by-the-saves-that-can-reach-a-read) also need scoped saves and clears in execution order, event fires, phases and delays, calls between scripts, on-action lists, simple existence guards and unknown entrances. Preserve these facts without source text or locations so a mod can supply or replace a callee. [Stellaris library format and validation](https://linear.app/yeager-j/issue/PDX-33/stellaris-library-format-and-validation) lists none of them. Step 7 must add them to format version 1.
- **Optional providers.** Gigastructural Engineering refers to ids of mods that a player possibly has. Its baseline has 485 rows for names of a different mod. Step 7 reads only the dependencies that a project names. [Optional mod content at game load](https://linear.app/yeager-j/issue/PDX-39/optional-mod-content-at-game-load) is not resolved.
- **Published libraries.** Step 7 tests the download of a library against a local server. The first published library revision comes with the release in step 15.
- **Modifier names.** No step checks a modifier name against the modifier table and the modifiers that a kind generates.
- **Event namespaces.** No step checks that the namespace of an event id is declared.
- **Values that end in a scope chain.** No step checks a `value_field` or `int_value_field` value that is a chain with a value link and not a number.
- **Declared scopes.** Step 6 infers the `FROM` of an event, the signature of a scripted trigger or effect and the type of a saved event target. The declarations that replace an inference are added syntax and belong to step 9.
- **Definitions inside a definition.** Kinds with `base_type`, such as `swapped_technology`, are not in the index. No rule refers to them.
- **Subtype groups.** The Paradox Language Support reference says that subtypes of one `## group` exclude each other. Vanilla contradicts this: 2,917 events are `triggered` and `hidden`, and the two are in one group. The tool applies all matching subtypes and keeps the group as data.

## Tickets that affect the order

- [Source formatting rules](https://linear.app/yeager-j/issue/PDX-34/source-formatting-rules) is not resolved. It blocks only source formatting in step 14.
- [User documentation](https://linear.app/yeager-j/issue/PDX-48/user-documentation) and [Agent authoring skill](https://linear.app/yeager-j/issue/PDX-41/agent-authoring-skill) are not resolved. They block step 15.
- [Localization files next to features](https://linear.app/yeager-j/issue/PDX-37/localization-files-next-to-features) and [Optional mod content at game load](https://linear.app/yeager-j/issue/PDX-39/optional-mod-content-at-game-load) are not resolved. They block no step.
- [Changes to the PDXScript parser](https://linear.app/yeager-j/issue/PDX-35/changes-to-the-pdxscript-parser) was canceled with no recorded answer. Step 2 decides the tree design.
- [Recursive expansion and execution limits](https://linear.app/yeager-j/issue/PDX-44/recursive-expansion-and-execution-limits) was canceled with no recorded answer. Step 12 decides the limits.

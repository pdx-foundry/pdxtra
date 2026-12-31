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
| 7 | Vanilla facts and assets | The facts of vanilla from the local Stellaris installation in `pdx check` and `pdx build`, with a private local cache. Compiler dependencies by path and Workshop id. Asset relationships and asset checks. `pdx install` for a pinned rule revision. | `pdx check` on each corpus mod gives the same diagnostics as the corpus run. A check with no installation stops with a clear error, and the reduced checks run only on request. |
| 8 | Thin language server and VS Code client | `pdx-lsp` with unsaved documents, cancellation and stale results. Live diagnostics in `.pdx` files and in the plain game files of a project. A choice for an author who also has a different tool. A quick fix for a missing rule pin. The TextMate grammar. | The agreement test, the position test and the scripted sessions pass. |
| 9 | Authoring features | Modules and output names, pass-through of existing mod files, registry markers, localization next to the definition, flag and event target declarations, scripted trigger and effect declarations, event scope contracts, on-action wiring, scope casts, suppressions and rule overrides. | Each feature has fixtures, and its emitted script matches golden output. The Hello Galaxy example builds to its golden mod, and Stellaris loads it with no entry in `error.log`. |
| 13 | Remaining commands | Ownership records and safe writing, `pdx deploy`, `pdx clean`, `--watch` and `pdx trace`. | Each configuration error has a fixture project that asserts the exit code, the JSON output and an unchanged destination. |
| 14 | Remaining editor features and the JetBrains plugin | Feature groups 2 to 5 from [Language server features for the first version](https://linear.app/yeager-j/issue/PDX-28/language-server-features-for-the-first-version), in order, for the language through step 9 and plain game files. Group 5 covers safe rename and other quick fixes. | All five groups work for the current language in VS Code and JetBrains. The scripted sessions check cross-file navigation and scope-aware completion without macros. |
| 10 | Basic expansion | Macro declarations, calls, labels, names and visibility, `for!`, `if!` and build settings. Add navigation, completion, hover and live expansion preview for these forms. | An untyped `study!` from [Eleven Seconds Early](echo.pdx), a loop over a list and a build condition expand correctly in the compiler and both editors. An error marks the argument that the author can correct. |
| 11 | Types and evaluation | Type annotations, inference, records, entries blocks, arithmetic, interpolation and script blocks as arguments. Extend editor support to typed arguments and constructed names. | [Research grants](research-grants.pdx) and [A Signal in the Dust](mapped-event-options.pdx) match golden output. Both editors trace results to the right row. |
| 12 | Recursion and execution limits | Recursive calls, a maximum call depth and limits on total work and output. Extend navigation and preview to recursive calls. | The full `ladder!` in [Eleven Seconds Early](echo.pdx) emits three technologies and matches golden output. The scripted session finds `tech_echo_2`, both source targets and `level = 2`. A call that never stops gives a diagnostic with a call trace. |
| 15 | Release | Installers, `pdx update`, the marketplaces, documentation, the agent authoring skill and the tested MCP bridge. | The release gates pass: zero error-level rows of class tool defect or rule defect, a game load by hand, two verified minor versions and a release record. |

## Tickets

The tickets are in the [v1](https://linear.app/yeager-j/project/v1-2f7e20a8a21d) project in Linear. Each step is a milestone, M1 to M15. One ticket is one pull request with its own acceptance criteria. Blocking relations give the order.

M1 to M9, M13 and [M14](https://linear.app/yeager-j/project/v1-2f7e20a8a21d/overview#milestone-68f545b3-1a51-465b-92a3-d4be780aeeb6) have tickets. M10 has its compiler tickets, PDX-226 to PDX-234, and they block its editor tickets. Only the editor work is filed for M11 and M12. When filing each of those milestones, link its compiler tickets as blockers of the editor features that use them.

The owner decided on 2026-12-28 to build step 13 before steps 10 to 12. The purpose is to write an existing mod again in the language, with a fast cycle of deployment and game test. The result gives data for steps 10 to 12. M13 has no ticket for `pdx trace`.

On 2026-12-29 the owner moved step 14 ahead of steps 10 to 12 so authors can use both editors while the language grows. The table follows build order and keeps the Linear milestone numbers.

## Deferred beyond v1

Source formatting and a Clippy-like linter for mod authors are outside v1 for both `.pdx` and plain game files. The [editor scope amendment](https://linear.app/yeager-j/issue/PDX-28) keeps compiler checks, quick fixes and the layout of generated files unchanged. [Source formatting rules](https://linear.app/yeager-j/issue/PDX-34) and the formatter tickets for [project files](https://linear.app/yeager-j/issue/PDX-219), [basic macros](https://linear.app/yeager-j/issue/PDX-221) and [typed and recursive macros](https://linear.app/yeager-j/issue/PDX-223) remain in the backlog.

## Parallel tracks

Steps 1 to 7 are in sequence. After step 7, three tracks can run in parallel.

- **Language:** step 9, then steps 10, 11 and 12 after step 14.
- **Editor:** steps 8 and 14. Start [Go to definitions across project files](https://linear.app/yeager-j/issue/PDX-196) and [Test JetBrains attachment alongside Paradox Language Support](https://linear.app/yeager-j/issue/PDX-195) in parallel. The exit test is [Prove all five editor feature groups in VS Code and JetBrains](https://linear.app/yeager-j/issue/PDX-220).
- **Commands:** step 13. `pdx trace` for a macro needs step 10, and for a recursive macro needs step 12.

Step 8 settled two editor questions. VS Code [gives unclaimed project scripts syntax colors](https://linear.app/yeager-j/issue/PDX-168). The owner [confirmed the time targets for live diagnostics](https://linear.app/yeager-j/issue/PDX-162/cancel-obsolete-work-and-report-long-work-in-the-language-server#comment-08ff4b9e). The targets are under 100 ms for up to 50 files and under 1 s for Gigastructural Engineering. Both measurements met the targets.

## Reasons for the order

- **Rules and scopes before the added language.** Each added feature emits plain script, and the same rule and scope engine checks it where it is placed. The project also gets a useful checker for plain PDXScript early, and vanilla is a free test corpus.
- **Thin slice before the rules.** It fixes the parts that are expensive to add later: Salsa inputs, an origin record on each item and the `CheckedMod` boundary.
- **Vanilla facts after scopes.** The facts of vanilla hold inferred script signatures, so their extraction uses the analysis.
- **Local installation before libraries.** The engine takes the facts of vanilla as an input value. The local installation supplies that value in step 7. A prepared file or a library can supply it later with no change to the checks.
- **`pdx install` before the language server.** The quick fix for a missing rule pin needs the download operation.
- **Incremental tests from step 3.** The test against a fresh engine needs no editor. Step 8 then proves only unsaved documents, cancellation and stale results.

## Where each quality gate starts

| Gate | Starts at step |
| -- | -- |
| Harness, baseline with classes, fixture pairs, hosted CI on two platforms | 1 |
| Incremental results against a fresh engine | 3 |
| Seeded mutations | 5 |
| Agreement test, position test, scripted sessions for diagnostics | 8 |
| Scripted sessions for definition and completion | 14 for existing syntax, 10 for basic expansion, 12 for the recursive lookup |
| Golden output for the three example mods | 10 to 12 |
| Fixture projects for configuration errors | 13 |
| Benchmark comparison, game load by hand, release record | 15 |

## Open points

The checks do not report what the tool cannot decide. These points remain after filing steps 14 and 10.

- **The limit between steps 10 and 11.** Step 10 has no type check before expansion. A value has the type that it has when it is evaluated. A type annotation, `!{...}`, arithmetic, entries, the loop with two bindings and a block as an argument give an error that says the form is not supported yet. A loop in step 10 cannot construct a name, so it cannot emit a family of definitions.
- **A call cycle is an error in step 10.** Step 12 replaces the error with a depth limit.
- **Choices in step 10 that the owner must confirm.** A build setting is a Boolean, an integer, a float or a string, and an array or a table is an error. The JSON report lists the active settings. An error that only some calls of a macro give, such as a wrong scope at one call, is reported at each such call and not at the body.
- **A build setting override in the editor.** `--set` is in step 10 for the commands. [Navigate generated definitions and uses in the selected build](https://linear.app/yeager-j/issue/PDX-205) adds the override to the language server and needs an approval of the owner for a new request.
- **Libraries are deferred.** The owner decided on 2026-12-27 to read the local installation for now. [Contents of a library in format version 1](https://linear.app/yeager-j/issue/PDX-141) holds the open question and the tickets that wait for it: PDX-146 to PDX-149 and PDX-152 to PDX-154. The local installation supplies each fact and the text of the inline scripts of vanilla, so the 1,310 calls from the three mods expand.
- **Continuous integration.** A runner has no game. `pdx check` stops there with an error, and the reduced checks run only on request. [Check and build a Stellaris mod in CI](research/08-ci-without-stellaris.md) compares two ways to give a runner its inputs. No step builds either one.
- **The previous minor version at a release.** Its evidence was a library. Step 15 needs a different answer.
- **One plugin for both file types.** The owner decided on 2026-12-28 that the plugin works in `.pdx` files and in the plain game files of a project. See the amendment on [Editor plugins and life next to existing tools](https://linear.app/yeager-j/issue/PDX-22/editor-plugins-and-life-next-to-existing-tools). The server attaches by project file and takes no language id from a different tool.
- **JetBrains next to Paradox Language Support.** Test the built-in client with the other plugin active before building the JetBrains plugin. If it cannot attach without taking over the file type, the owner must decide how to proceed.
- **Editor controls.** [Show optional current scope hints in both editors](https://linear.app/yeager-j/issue/PDX-213) starts with one hint per scope change. The owner can change this placement. Agree on any new public settings or requests before adding them, including the step 10 command for [Preview expansion in a live read-only editor tab](https://linear.app/yeager-j/issue/PDX-214).
- **Editor tests.** The [quality gates](https://linear.app/yeager-j/issue/PDX-49) call for hosted macOS and Windows tests. The current workflow runs the server sessions on Windows and the VS Code tests on Linux. The README calls for a local macOS run.
- **The analysis of a dependency has no cache.** Gigastructural Engineering as a dependency took 11.6 s. Step 8 loads it in the background.
- **Choices in step 9 that the owner must confirm.** The form of a rule override: a table in `pdx.toml` or a block in a module. Two decisions differ. Where the scripted variables of a module are emitted (first choice: at the start of each generated file that uses them). How a marker selects the key of a kind with several keys, such as a sprite (first choice: `name: sprite.subtype`). One declaration for local and global saves of an event target. A warning for a scope cast that changes nothing.
- **Rule overrides correct scopes only.** No decision covers a project correction of cardinality or of a value form.
- **Variables have no declaration form.** The decision names flags only.
- **Quotes inside a script argument.** Step 9 needs a game test before the emitter writes quoted text inside a quoted argument.
- **`pdx trace` has no ticket.** Its source map belongs to the ownership record of a destination, and the record has a format version for that addition. A trace through a macro needs step 10, and a trace through a recursive macro needs step 12.
- **Commands that wait for libraries.** `pdx install stellaris` and `pdx library` are in the decision on commands. They wait for [Contents of a library in format version 1](https://linear.app/yeager-j/issue/PDX-141).
- **Deployment does not enable a mod.** The author enables it one time in the launcher. No step reads or writes the playsets of the launcher.
- **Choices in step 13 that the owner must confirm.** File discovery skips each recorded destination in the project, so that a one-time `--out release` needs no `exclude` entry. The Stellaris installation is a rejected destination. The tool writes a `.gitignore` file into `.pdx/`. An interrupted write is put back to the old state and not finished. The form of the selection in `pdx clean`.
- **Optional providers.** Gigastructural Engineering refers to ids of mods that a player possibly has. Its baseline has 485 rows for names of a different mod. Step 7 reads only the dependencies that a project names. [Optional mod content at game load](https://linear.app/yeager-j/issue/PDX-39/optional-mod-content-at-game-load) is not resolved.
- **Modifier names.** No step checks a modifier name against the modifier table and the modifiers that a kind generates.
- **Event namespaces.** No step checks that the namespace of an event id is declared.
- **Values that end in a scope chain.** No step checks a `value_field` or `int_value_field` value that is a chain with a value link and not a number.
- **Declared scopes.** Step 6 infers the `FROM` of an event, the signature of a scripted trigger or effect and the type of a saved event target. The declarations that replace an inference are added syntax and belong to step 9.
- **Definitions inside a definition.** Kinds with `base_type`, such as `swapped_technology`, are not in the index. No rule refers to them.
- **Subtype groups.** The Paradox Language Support reference says that subtypes of one `## group` exclude each other. Vanilla contradicts this: 2,917 events are `triggered` and `hidden`, and the two are in one group. The tool applies all matching subtypes and keeps the group as data.

## Tickets that affect the order

- [User documentation](https://linear.app/yeager-j/issue/PDX-48/user-documentation) and [Agent authoring skill](https://linear.app/yeager-j/issue/PDX-41/agent-authoring-skill) are not resolved. They block step 15.
- [Localization files next to features](https://linear.app/yeager-j/issue/PDX-37/localization-files-next-to-features) and [Optional mod content at game load](https://linear.app/yeager-j/issue/PDX-39/optional-mod-content-at-game-load) are not resolved. They block no step.
- [Changes to the PDXScript parser](https://linear.app/yeager-j/issue/PDX-35/changes-to-the-pdxscript-parser) was canceled with no recorded answer. Step 2 decides the tree design.
- [Recursive expansion and execution limits](https://linear.app/yeager-j/issue/PDX-44/recursive-expansion-and-execution-limits) was canceled with no recorded answer. Step 12 decides the limits.

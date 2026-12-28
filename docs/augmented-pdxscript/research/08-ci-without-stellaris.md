# Check and build a Stellaris mod in CI

27 December 2026 · Research for [Contents of a library in format version 1](https://linear.app/yeager-j/issue/PDX-141/contents-of-a-library-in-format-version-1). This is a proposal. The [Wayfinder Map](https://linear.app/yeager-j/project/wayfinder-map-dd74974e20c2) has not changed.

**Keep CI. Defer a public `.pdxlib` format.** Prepare the game and dependencies once with the selected compiler and rules. Give the runner that data. Check and compile the checkout afresh on every change.

Start with a trusted job that has permission to use the inputs. A public fork that can run the same checks without credentials is a separate distribution problem. If neither the project nor PDXtra can supply the data, defer the full check on that runner. A green result from checking fewer things would be misleading.

This narrows [Vanilla data supply](https://linear.app/yeager-j/issue/PDX-23/vanilla-data-supply) and [Compiler dependencies](https://linear.app/yeager-j/issue/PDX-27/compiler-dependencies). The project supplies its inputs. PDXtra need not bundle vanilla, host several game revisions or support libraries exchanged between unrelated projects.

There are two practical choices. **Pick one.**

- If the runner can receive script text, supply the script files and an index of localization keys. This is the simplest design. It moves about 5.3 MB of compressed vanilla input and takes about six seconds to analyze on the test machine.
- If the runner can receive derived analysis data only, save the engine’s existing `Facts` for that compiler release. The compressed vanilla data took 2.36 MB. Replaying it matched 3,962 diagnostics and 191,127 resolved reference sites across four mods.

## What has to cross the boundary?

If the whole event chain or the scripted effect and its caller are in the mod, CI already has the code. The hard case is a call **across** projects. Consider a mod that supplies A and C while a dependency supplies B. A saves a colony as `site`. These two versions of B are both country events.

```pdx
# B, version 1
save_event_target_as = site
country_event = { id = example.3 }

# B, version 2
country_event = { id = example.3 }
save_event_target_as = site
```

In the current checker C receives a country in version 1 and a colony in version 2. In C’s trigger, `event_target:site = { is_ai = no }` is valid only in version 1. The two exports were **byte-identical after removing target flow**. Even their list of typed saves agreed. No reader of those bytes could recover the right answer for both versions.

I also replaced B in the mod. The checker used the replacement, and it could now point to both saves in the overwrite warning. With B imported, the type propagated but B’s source location was absent. These are results for the [analysis model](https://linear.app/yeager-j/issue/PDX-132/type-saved-event-targets-by-the-saves-that-can-reach-a-read), without running Stellaris.

| Experiment | What the checker needs at the call |
|---|---|
| In 4.6.2, `grant_fe_building` sets `$BUILDING$_can_build` in `common/scripted_effects/fallen_empire_scripted_effects.txt`, line 2911. I called it with a new name. Changing the argument or removing the call brought back the unknown-flag warning. | A typed pattern, guards and forwarded arguments. A matching writer establishes a known name. Whether the flag is set when the player reaches the read is a different question. |
| `[[CAPITAL] capital_scope = { $ACTION$ } ]` and `[[!CAPITAL] $ACTION$ ]` | Keep the guard and scope at each insertion. In a country, `CAPITAL = yes` places the argument on the capital colony. Omission and `no` keep the country. A single list of allowed scopes loses the connection to the guard. |
| A calls B, which fires C | Keep the order of saves and fires, the scope changes and the calls. Resolve the calls against the mod’s replacements and contributions to on-actions. A final list of targets at B’s exit is too late. |

The [engine already exports these facts](../../../crates/pdx-analysis/src/engine.rs#L26). [Patterns and conditional checks](../../../crates/pdx-analysis/src/signature.rs#L6) and [ordered target operations](../../../crates/pdx-analysis/src/registry/fields/targets/flow.rs#L62) are part of the checker. It [resolves imported edges together with local definitions](../../../crates/pdx-analysis/src/registry/fields/targets/graph.rs#L53). Use this one implementation. The old [format decision](https://linear.app/yeager-j/issue/PDX-33/stellaris-library-format-and-validation) describes conditional required arguments but omits several of these facts.

## What I would build

The author would prepare one file when the inputs change. The project’s CI would provision that file like any other pinned build input. These commands are a proposed interface.

```sh
# On the maintainer’s machine
pdx prepare --from "$STELLARIS_PATH" --out "$INPUTS"

# In CI or on the maintainer’s machine
pdx check --inputs "$INPUTS"
pdx build --inputs "$INPUTS"
```

A job that needs output can run just `build` because it checks first.

1. **Prepare once on a machine with the inputs.** Use the same file selection and analysis as the local check. Collect vanilla and each named dependency separately. Keep the sources distinct so the checker can report conflicting definitions. Record which vanilla input was used to infer a dependency. Keep the mod under test out of this step.
2. **Pin one result.** Record the exact analysis build, effective extraction rules, game build, selected content, dependency identities and input digests. Keep an expected digest for the prepared data in trusted configuration. Invalidate on a change to these inputs. A change to the mod, including an override, must work with the same data.
3. **Use the same result locally and in CI.** Give `pdx check` and `pdx build` the prepared data explicitly. Neither command should discover Steam, fetch missing data or choose a different version. Missing, corrupt, incompatible or incomplete required input is one setup error. Do not emit files. The editor can continue independent checks.
4. **Recompute the mod.** Rebind calls, apply the mod’s arguments, solve target flow and check references. Render only a checked mod. Keep dependencies out of the output. Report the input identity and skipped external calls separately from whether the process finished.

With script inputs, the runner uses the normal reader and derives the facts itself. Include the key index before analysis. With derived inputs, treat the file as a **disposable compiler cache**. Keep the encoding private to that compiler release, with one portable representation across supported hosts. Regenerate on incompatible changes. Rust’s [compiler metadata](https://rustc-dev-guide.rust-lang.org/backend/libs-and-metadata.html) and [version mismatch behavior](https://doc.rust-lang.org/error_codes/E0514.html) are useful precedents.

The cache still serializes control flow. Changing the extension buys nothing. The current plan already rejects unsupported formats. The saving comes from dropping the separate public data model, arbitrary third-party producers, independent releases and version selection. Only the source option removes the need to put the analysis model on disk.

For the open Wayfinder question, keep **all seven groups** in the internal cache. They are writer names by kind, variable forms, name patterns and forwarding, guarded argument checks, typed target saves, ordered target flow and inline paths. Preserve the rest of `Facts` too. Make a separate decision about which data can be published. Defer publication of the cache, including as an embedded file.

This still needs a writer, reader, checks for missing inputs and bounds on decoding. Keep it out of untrusted project files. Verify the expected digest **before** decoding. A checksum inside a file, or changed with it by a contributor, cannot establish provenance. A general import feature would also have to validate the graph, including branch destinations, nested operations, selectors and work limits. The experiment used its own trusted output.

## Other ways to meet the goal

| Approach | When to choose it | Cost or limit |
|---|---|---|
| Supply script inputs and a localization key index | Simplest if the runner may read game scripts. In that case I would use this **instead of building the cache**. | No disk format for semantic facts. More analysis on each job. The runner receives script text. |
| Bundle one prepared data set with a compiler release | Best for public forks **if** PDXtra can distribute that exact data. Pin the tool to pin the data. | The maintainer must review and regenerate it. Dependency mods need their own permission and input path. |
| Let each author publish a general library | Useful if exchanging data independently of a compiler release becomes a product goal. | Adds support for arbitrary inputs, validation, distribution, compatibility and stale summaries. The CI goal alone does not require this. |
| Record only answers for the current mod, as in [SQLx offline preparation](https://docs.rs/sqlx/latest/sqlx/macro.query.html#offline-mode) | Useful for isolated lookups with explicit inputs. | A local override or new caller can change an unchanged lookup. Tracking every dependency is complex. Keying on the whole mod makes every edit require another preparation and gives CI little independent work. |
| Run a checker service beside the game | Keeps the game inputs on the owner’s machine. | A service must be available and handle untrusted mods. The job now relies on another machine with game data. |
| Run only local syntax and field checks | Useful as a clearly labeled fallback for forks without the required inputs. | Misses real errors. It cannot promise a full build. [Script arguments](https://linear.app/yeager-j/issue/PDX-24/scripted-trigger-and-effect-declarations) will even need signatures to decide whether to quote a block. If that decision cannot be made, fail instead of guessing. |

[Terms and CI access](ci-input-rights.md) are the main constraint on distribution. I found no explicit permission covering this full export. Even after the current code strips source positions and defaults, five vanilla target operations retained inline arithmetic as strings. Ordered control flow also discloses behavior. Do not commit the experimental export or assume that a private upload, compression or a different filename settles permission.

## Measurements

I used a disposable copy of [PDXtra `edf1f76`](https://github.com/pdx-foundry/pdxtra/tree/edf1f76d17d6a1f4cf214ac93e5175b3365a9210), bundled [rules `9296c55`](https://github.com/yeager-j/cwtools-stellaris-config/tree/9296c55fd21ec9535fdddc3b02cb47a5be4406fc), Stellaris 4.6.2 (9281) and the [recorded Workshop inputs](../../../crates/pdx-corpus/baselines). The unchanged release corpus matched the reviewed baselines. All 532 workspace tests passed. No baseline was rewritten.

### Can the existing analysis survive a file round trip?

Yes, for the inputs tested. I added temporary Serde encoders to the types reachable from `Facts`, encoded non-string map keys as ordered pairs and omitted source locations already cleared on export. I wrote compact JSON, read it into a fresh engine and asserted equality. I repeated preparation in another process. The vanilla and Ancient Cache of Technologies files were byte-identical between runs. Both Acquisition and Override used that dependency.

| Checked mod | Identical diagnostics | Identical resolved reference sites | External inline calls |
|---|---:|---:|---:|
| Gigastructural Engineering | 3,483 | 129,688 | 635 |
| Acquisition of Technology | 342 | 42,833 | 306 |
| Ancient Cache of Technologies Override | 89 | 16,936 | 400 |
| Precursor Selection | 48 | 1,670 | 0 |
| **Total** | **3,962** | **191,127** | **1,341** |

I compared complete diagnostic values, including severity, arguments, ranges, rule sources and related locations. Target coverage also matched. The earlier [file counts](https://linear.app/yeager-j/issue/PDX-82/supply-the-facts-of-vanilla-and-of-a-dependency-to-a-project#comment-3176f978) used 4.6.1 and different dependency inputs. The table counts expanded calls that reached an external path in this run, including dependencies.

I compared the outcome of **358 seeded edits** on the four mods, using seed 81. The two runs matched at every site. Both caught 356 mistakes. Both missed the same two scripted modifier references in Gigastructural and Acquisition, already in the [known failures](../../../crates/pdx-corpus/known-mutations.txt) for [reference mutations](https://linear.app/yeager-j/issue/PDX-112). Equal results preserve existing gaps too.

| Vanilla input | Uncompressed | gzip, level 6 |
|---|---:|---:|
| Full experimental `Facts` | 81.64 MB | 2.36 MB |
| Localization keys, languages, layers and completeness alone | 44.54 MB | 1.03 MB |
| Target flow alone | 33.91 MB | 0.87 MB |
| Patterns and conditional argument checks, measured separately and added | 0.26 MB | 0.02 MB |
| All 2,407 script files, excluding translations | 35.69 MB | 4.26 MB |
| All 4,753 files read by the current corpus loader, including translations | 214.95 MB | 52.87 MB |

Decimal MB. For source files the compressed stream includes paths and lengths. These figures exclude the proposed asset inventory, integrity checks and release packaging. The dependency facts took another 0.25 MB compressed. Local release runs took about 7 seconds to derive vanilla facts and 0.2 seconds to read and decode the uncompressed JSON. These are indicative timings from one Mac.

**The source alternative worked too.** Supplying the scripts plus the localization index **before analysis** produced identical facts for both providers. Adding the index after analysis changed the recorded flow of eight vanilla events, including `utopia.2602`. An input bundle of scripts and keys would take roughly 5.3 MB for vanilla. This avoids serializing control flow at the cost of supplying actual scripts. It does not automatically expand them inside another project.

### What happens if we simplify the exported data?

I removed fields from both providers after extraction and kept the mod, rules and other fields fixed. Each row is a separate run. The counts compare complete diagnostics, including changes to arguments.

| Change | Added | Removed | Interpretation |
|---|---:|---:|---|
| Keep flat target saves, remove ordered flow | 0 | 22 | 301 fewer typed reads and 19 fewer provably missing reads. Uncertain reads rose from 866 to 1,186. |
| Remove only name templates | 0 | 0 | All 150 uses of vanilla patterns disappeared. The synthetic new-name test lost a valid writer. |
| Remove only conditional argument checks | 0 | 0 | The guarded example caught scope errors that a simple signature missed. |
| Remove scripted variable forms and names | 5,004 | 70 | Spurious missing-variable reports and changed suggestions. |
| Remove values written by scripts | 1,187 | 19 | The checker loses known writers. |
| Approximate the original list by removing all five groups and flat target saves | 6,191 | 111 | Enabling complete lookup on partial data creates false absences. |

Of the 22 lost diagnostics, 19 were missing targets, one was a scope mismatch and two were overwrite warnings. The [baselines](../../../crates/pdx-corpus/baselines) classify 13 as input defects and nine as unresolved. The count alone cannot tell us which reports are right.

### What the round trip misses

[Library equality](https://linear.app/yeager-j/issue/PDX-153/prove-that-a-check-with-libraries-equals-a-check-with-game-files) compares fresh facts with decoded facts. [Both paths](../../../crates/pdx-corpus/src/main.rs#L112) already discard information before the comparison.

- Two inline files with the same path, one setting a country flag and the other a planet flag, produced identical facts. A country call should reject the latter. The [current expander](../../../crates/pdx-analysis/src/registry/inline.rs#L685) sees the path and expands neither.
- Two effects whose only difference was `$BUILDING|refinery$` versus `$BUILDING|observatory$` also produced identical facts. When the caller omits `BUILDING`, the generated names differ. An explicit argument worked. [The exporter deliberately drops defaults](../../../crates/pdx-analysis/tests/analysis/script_names.rs#L297).

I repeated the mod checks with the external inline files available to the expander. For this experiment local paths took precedence, followed by the dependency and then vanilla. This added 1,497 expansions including nested calls. It added 30 diagnostics and moved eight existing variable errors to the call with related locations. The 30 comprised seven duplicate fields, seven unknown fields, six scope mismatches, two invalid values and eight unknown references. The experiment measures the difference. It does not establish game load order or classify those findings.

For the first release, keep native inline calls in the emitted mod. With path-only data, check the path and report the number of calls left unexpanded. Defer only conclusions that depend on the missing expansion or default, including absence of a possible writer. Use identical inputs in both environments. Never improve the result silently because a developer happens to have Stellaris installed.

For example, the vanilla `grand_archive/mutations/component_dynamic_cost` inline file uses `COST` in several nested cost and upkeep expressions. A list of field names cannot check them. If expansion is a release requirement, provide authorized text to the existing expander or defer the full CI promise. A summary that implements every substitution rule would become a second expander.

### File selection changed more than serialization

The [corpus loader](../../../crates/pdx-corpus/src/baseline.rs#L91) scans fixed directories. The [CLI loader](../../../crates/pdx-project/src/lib.rs#L70) follows rule paths and a small explicit list. Holding the same imported facts fixed and switching loaders added **5,000 diagnostics** across the four mods. This measures the effect of file selection. Each new finding still needs review.

| Cause | Change |
|---|---:|
| Additional files in `gfx/` | 4,780 warnings |
| Additional files in `interface/` | 112 errors and 21 warnings |
| Two omitted Gigastructural tag files under `common/` | 87 errors |

I isolated the four omitted text files. Restoring just `common/component_tags/00_giga_tags.txt` removed 77 unknown references. Restoring just `common/job_tags/giga_job_tags.txt` removed 10. Restoring both on the common file set exactly recovered Gigastructural’s corpus result. The comparison excludes command-level version warnings.

With a temporary input hook, `pdx check` and `pdx build` ran with an empty home and a nonexistent game path. Both rejected a misspelled vanilla prerequisite and wrote nothing. A correct technology produced the expected script. The unmodified CLI accepted both spellings because [its loader supplies no vanilla facts](../../../crates/pdx-project/src/lib.rs#L67), which [disables reference checks](../../../crates/pdx-analysis/src/engine.rs#L100). Its [`complete` field](../../../crates/pdx-cli/src/report.rs#L93) only says whether analysis finished.

On the four existing mods, the two commands returned the same diagnostics and withheld output on errors. I ran these tests locally on a Mac with Stellaris installed elsewhere. A clean hosted runner remains a separate acceptance test.

## Changes I would make to Milestone 7

I read [all 13 tickets](https://linear.app/yeager-j/project/v1-2f7e20a8a21d/overview#milestone-d0140dc9-9c95-4265-88c5-93e3a82241a2). I would change the exit test before starting the file format.

| Work | Recommendation |
|---|---|
| [File inventory](https://linear.app/yeager-j/issue/PDX-142) and [sprites](https://linear.app/yeager-j/issue/PDX-143), [sounds and meshes](https://linear.app/yeager-j/issue/PDX-144), [file paths](https://linear.app/yeager-j/issue/PDX-145) | Keep these independent of publication. Share discovery first. Include complex enum sources, inline files and variables. Keep asset definitions, relationships and file existence distinct. |
| [File format](https://linear.app/yeager-j/issue/PDX-146), [generation](https://linear.app/yeager-j/issue/PDX-147), [selection](https://linear.app/yeager-j/issue/PDX-148) | Replace with one preparation step and one explicit input. Require exact tool and rule compatibility. Rebuild stale data. |
| [Dependencies](https://linear.app/yeager-j/issue/PDX-150) and [dependency libraries](https://linear.app/yeager-j/issue/PDX-152) | Resolve named sources at preparation. Preserve separate providers and conflict checks. Defer independent dependency publishing. |
| [Bundle](https://linear.app/yeager-j/issue/PDX-149), [installation](https://linear.app/yeager-j/issue/PDX-151) and [4.5 support](https://linear.app/yeager-j/issue/PDX-154) | Defer public game data and version downloads. Keep rule installation separate. Move the second game version to a release decision and revisit the [two-version commitment](https://linear.app/yeager-j/issue/PDX-36) explicitly. |
| [Equivalence](https://linear.app/yeager-j/issue/PDX-153) | Keep this as the gate. Test fresh versus restored facts, then real CLI input selection, seeded mistakes, output bytes and known gaps. Run the same positive and negative examples on a clean runner with no Steam directory. |

The decisive test is to **change the mod after preparation**. Give it a new flag argument, switch `CAPITAL` and replace event B. CI must change its answer without refreshing the provider data. Changing the selected game, rules or dependency must instead require matching new inputs.

## Reproduce the comparison

Run the [research script](ci-replay/run.py) from the repository root. It uses Python 3, Git, tar and the Rust toolchain. It reads the two recorded commits from the local Git repositories, builds a temporary copy with Cargo offline and discards that copy on exit. Fetch the locked dependencies and initialize the rules submodule first, as in the [README](../../../README.md). The first command needs no Steam files. The other two require the local corpus. They print input identities so you can detect a game or Workshop update.

```sh
python3 docs/augmented-pdxscript/research/ci-replay/run.py
python3 docs/augmented-pdxscript/research/ci-replay/run.py --corpus
python3 docs/augmented-pdxscript/research/ci-replay/run.py --mutations
```

The first run uses [made-up examples](ci-replay/probe.rs). The corpus run compares fresh and restored facts, removes fields one group at a time, supplies external inline text, compares the two file loaders and runs a CLI build test. The longer mutation run compares the outcomes of the repository’s seeded edits. The experimental reader trusts data generated inside that run. Do not use it as a reader for third-party files.

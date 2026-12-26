# PDXtra

## Wayfinder Map

Use Linear as the source of truth for the `wayfinder` skill. The PDXtra team tracks the [Wayfinder Map](https://linear.app/yeager-j/project/wayfinder-map-dd74974e20c2) project. The map is located in the project's description.

Create tickets as issues of the map in the same project. Use one label from the Wayfinder group per issue. Use Grilling, Prototype, Research or Task for each ticket in the project. Set dependencies with Linear’s blocking relations.

Choose an unassigned Todo ticket with no open blockers. Assign it to yourself and set it to In Progress before starting. When you close a grilling session, record the full answer in a Linear comment, mark the ticket Done and add a one-line summary with a named link under Decisions so far on the map. Record excluded work under Out of scope instead. Keep research and prototypes in `docs/augmented-pdxscript/` and link them from their tickets.

During grilling sessions, ground questions in PDXScript or our augmented language where appropriate, using example code from Vanilla or from mods. Language can be imprecise, so code examples help.

During grilling sessions, use the `$engineering-principles` skill for engineering questions. Skip it for product questions.

## Stellaris config changes

These rules affect other tools and mod authors. Group diagnostics by cause. Check the input, the checker and the rule before deciding which one to change.

- Cite the game version and the source for each correction. Prefer game documentation, script logs or a reproducible game test. When documentation is silent, look for consistent vanilla examples and counterexamples. Separate vanilla from mods and placeholders. A mod example or a lower diagnostic count alone is insufficient.
- Trace inheritance, inline scripts and subtypes before relaxing a requirement. For example, an advisor event can omit a picture and an inherited event can get its title from its base. Keep the checks for ordinary visible events.
- Make the smallest change the evidence supports. Check every caller of a shared alias. Preserve scope, value types, limits and intentional warnings. Repeated keys do not prove that the game uses every value. Support for `!=` does not imply support for `>`.
- Test a valid example and a nearby invalid one. Run `cwt-lint` with the shared plugin rules described in README.md. Compare corpus diagnostics before and after by file, line and arguments. Investigate unexpected additions and removals.
- Record unresolved cases separately. Submit corrections for independent review on [our config fork](https://github.com/yeager-j/cwtools-stellaris-config). The owner handles [upstream](https://github.com/DragonKnightOfBreeze/cwtools-stellaris-config) submissions. PDXtra can pin a merged fork change before upstream accepts it. Keep a bundled rule revision update in a separate commit.

## Baseline Updates

If your changes caused a baseline update to the diagnostics, triage each change and group them by cause. Take one pass at each group and attempt to eliminate them. If a rules change is required, follow the above standards and submit a PR to our fork. Game knowledge can be found in the `pdx-knowledge` folder. Once the first pass is complete, surface the remaining baseline changes to the user grouped by cause for further discussion.

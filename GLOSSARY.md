# Augmented PDXScript

Augmented PDXScript is a language for writing Stellaris mods.

## Language

A **module** groups related mod content and can declare child modules. Each top-level module and its descendants share an output name, so a modder can split the source across files while keeping the same emitted filenames.

A **macro** is reusable script that the compiler expands at a call such as `study! = tech_echo_1`.
_Avoid_: template, inline script

A **macro parameter** names a value supplied by a **macro** call or a default. In `macro! study($tech)`, the use `has_technology = $tech` gives the parameter its **inferred type**, `technology`.

An **inferred type** is a type implied by how a **macro parameter** is used or, if those uses leave the type open, by its default value.

A **build setting** is a read-only value with a default in a `[build.<name>]` table in `pdx.toml`. For example, `base_cost = 2000` in `[build.config]` gives `$config.base_cost` the type `int`.

An **inline script** is a native script file that Stellaris inserts at an `inline_script = ...` call when it loads the mod.

A **call label** supplies a **token** named `$ID` inside a **macro**. In `tech_echo: ladder! = { ... }`, the label is `tech_echo`, and the **macro** chooses which game ids to define.

An **entries block** (`entries<K, V>`) holds key and value pairs in source order. Keys can repeat. All keys share a type and all values share a type.

A **value list** (`list<T>`) holds values of a common type in source order, such as `{ physics society engineering }`. In a list of **opaque script values**, each anonymous block is one item.

A **record** groups fields by name. Each field occurs once and has its own type.

A **named record** has a declared type, such as `RewardOption`. Two named record types remain distinct even if they declare the same fields.

An **anonymous record** has no declared type name. A **macro** that needs only a **string** field called `name` can accept any **record** with that field, including a **named record** with additional fields.

A **build-time loop** (`for!`) repeats script for each pair in an **entries block**, each item in a **value list**, or each integer in a range.

A **build-time condition** (`if!`) selects the first matching branch to include in the mod. Stellaris evaluates ordinary `if` blocks during play.

An **expansion preview** shows the script the compiler generates for the selected build settings. It is read-only.

A **vanilla declaration** is a read-only description of a vanilla **game id** based on the selected **Stellaris library**. It shows the known kind, scope or signature when the original game script is unavailable.

**Current scope** (`THIS`) is the game object on which a trigger or effect runs. A conditional or `hidden_effect` keeps the enclosing block’s current scope.

A **script signature** describes the scope requirements and **script parameters** of a scripted trigger or scripted effect.

A **script parameter** is a name in a scripted trigger or scripted effect that stands for script supplied by a caller. An optional parameter can be omitted. A default supplies a replacement at a use when the caller omits the argument.

A **name template** is a pattern that a scripted trigger or effect uses to form a name from **script parameters**. For example, an effect that sets the country flag `$BUILDING$_can_build` sets `refinery_can_build` when called with `BUILDING = refinery`.

An **effect parameter** accepts actions and a **trigger parameter** accepts conditions. Their scope arguments describe where the supplied script runs. For example, `effect<planet>` accepts actions that run on a planet, even when the caller is a country.

A **token** (`token`) is a single unquoted script value that can also form part of a name. For example, `pacifist` supplies the suffix in `is_pacifist`.

An **opaque script value** is a block of conditions or actions that a **macro** can store, forward or place without access to its contents. A **record** field, a **value list** item or the value of a pair in an **entries block** can hold one.

A **script block argument** supplies an **opaque script value** to a **macro**. For example, `trigger = $trigger` supplies the whole block, while `trigger = { is_ai = no $trigger }` inserts its contents after `is_ai = no`.

A **string** (`string`) is character data. A string in a log field supplies a log message. A string in a localization field supplies **inline text**.

An **integer** (`int`) is a whole value, such as a loop bound. A **decimal value** (`float`) can include a fraction, such as the resource amount in `add_resource = { energy = 0.48 }`.

A **build-time expression** supplies a typed value when the mod is built. A variable reference can supply an entire **entries block**. A calculation can supply a technology cost.

**Build-time interpolation** (`!{...}`) inserts a **scalar value** from a **build-time expression** into a **string** or **token**. For example, a level number can form part of a technology name or its **game id**.

A **scalar value** is an **integer**, a **decimal value**, a Boolean, a **string**, a **token**, a **game id** or a **localization key**.

A **declared scope** is the set of types a modder allows for one scope slot in a **script signature**. For example, the **current scope** can be a country or a planet while `FROM` must be a system.

**Inferred scope** is the scope requirement derived from the contents of a scripted trigger or scripted effect when the modder omits its **declared scope**.

An **unrestricted scope** permits any scope type in a particular slot of a **script signature**.

An **unknown scope** means the scope type or requirement for a particular slot could not be determined. Other slots can still have known requirements.

An **event scope contract** is the set of scope types an event requires in its declared `FROM` slots when it fires.

An **on-action** is a named hook that the game or a script can fire. Several definitions can add events and weighted choices to the same on-action.

**Saved event target** is a named reference to a game object saved by script. A modder can declare the scope type of the objects that the target can hold.

**Flag kind** identifies which game objects a flag belongs to. A country flag and a planet flag can share a name and hold independent state.

A **dynamic flag** is a flag whose name includes the id of a game object selected by a scope expression at runtime. For example, `rebel_empire_@root` and `rebel_empire_@prev` name the same flag on a given country when `ROOT` and `PREV` refer to the same object.

A **game id** is the name Stellaris uses to identify an item of a given kind, such as the technology `tech_space_science_1` or the event `resonance.1`.

An **asset file** supplies content that Stellaris loads, such as a texture, a mesh or an audio clip.

An **asset reference** identifies an **asset file** by path or a definition by **game id**. For example, an event names a sprite and the sprite gives the path to its texture.

A **localization key** is the name Stellaris uses to look up display text in a player's language.

A **localization layer** groups translations by purpose. The ordinary layer supplies text for a **localization key**. The replacement layer overrides that text for the languages it supplies.

**Inline text** is display text that an author supplies directly in a localization field, such as a technology name or an event title.

A **compiler dependency** is another mod whose definitions the author makes available for reference checks.

A **dependency library** is a portable snapshot of the **game ids**, **localization keys**, **script signatures**, **asset references** and file paths supplied by a **compiler dependency**.

A **descriptor dependency** names another mod that should load before this mod when both are enabled.

A **scope cast** is a modder’s assertion of the scope type at one use. That type applies when checking the block and has no effect in the game.

A **tool release** groups the compiler, standalone language server and both editor plugins under one version number. The **Stellaris library revision** and **rule revision** have separate identifiers.

The **minimum tool version** is the earliest **tool release** a project accepts for checking or building. It applies separately to the compiler and the language server.

**Verified compatibility** means a **tool release** has passed checks with the libraries, rules and sample mods for a Stellaris minor version.

**Best-effort compatibility** means a **tool release** can use the selected library and rules for a Stellaris version outside its verified range, without a guarantee that all checks are correct.

The **corpus** is the real Stellaris script that the tool is tested against: the vanilla game files and selected published mods. Vanilla supplies every kind of content. Each mod supplies a modding pattern, such as overrides of vanilla files or references into a different mod.

A **baseline** is the reviewed list of diagnostics that the tool is expected to report for the **corpus**. A difference between a run and the baseline must be reviewed.

Each **baseline** entry has one class. An **input defect** is a real mistake in the vanilla files or the mod. A **rule defect** is a mistake in the **rule data**. A **tool defect** is a diagnostic that the tool reports incorrectly or cannot yet decide. An **unresolved** entry is a diagnostic that the tool reports correctly from the **rule data**, where no person has yet decided if the rule data or the script is wrong.

The **core library** is the part of the standard library that defines built-in types and operations for a compiler version.

The **Stellaris library** is the part of the standard library that records vanilla **game ids**, **localization keys**, **script signatures**, **asset references** and file paths for a specific Stellaris version.

A **Stellaris library revision** is one edition of the **Stellaris library** for a specific game version. A correction can change the revision while the game version stays the same.

The **library format version** identifies the structure shared by **Stellaris libraries** and **dependency libraries**. Many **Stellaris library revisions** can use the same format version.

A **Stellaris library pin** is a project's explicit choice of an exact **Stellaris library revision**.

**Rule data** is the set of cwtools rules that describes which fields, values and scopes Stellaris accepts.

A **rule revision** is a snapshot of the **rule data** at a specific commit in the Stellaris config repository.

A **rule pin** is a project's explicit choice of a **rule revision**. Without a pin, the project uses the revision supplied with the tool.

A **rule override** is a project-local correction to a named part of a cwtools rule. It applies wherever the project uses that rule.

A **checked mod** is a mod with a complete output plan and no blocking errors under the active build policy. It retains permitted exceptions and uncertainties.

A **rendered mod** is the set of files and their contents ready to write or deploy for a **checked mod**.

**Install** (`pdx install`) makes the revisions selected by the project's **rule pin** and **Stellaris library pin** available locally.

**Deploy** (`pdx deploy`) builds the mod into the project’s output directory, then copies that build’s **owned files** into the Stellaris mod directory and creates the launcher descriptor.

A **destination** is the output directory of a build or deployment. For a deployment, it also includes the launcher descriptor beside the mod directory.

A **current destination** is the **destination** selected by project settings or defaults without command-line overrides.

A **previous destination** is a recorded **destination** other than a **current destination**. For example, a one-off build into `release/` leaves `out/` current and makes `release/` a previous destination.

An **owned file** is a file the compiler recorded as part of its last successful build or deployment to a **destination**. It can be a generated file or a copy of a project file.

**Clean** (`pdx clean`) removes **owned files** from selected **destinations** and preserves unrelated files.

**Trace** (`pdx trace`) links an output location or a Stellaris log entry to the source recorded for a **destination**. It uses the last successful deployment by default. A match based only on a **game id** or **localization key** is a suggestion.

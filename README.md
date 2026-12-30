# PDXtra

Start with [Hello Galaxy](examples/hello-galaxy/src/mod.pdx). When a country
surveys a system in a nebula, **The Hum Returns** sets a country flag.
The flag lets **Crystal Resonance Theory** enter the research draw once
the other requirements are met.

From the repository root, initialize the rules and build the example with stable Rust.

```sh
git submodule update --init
cargo run --bin pdx -- check --project examples/hello-galaxy
cargo run --bin pdx -- build --project examples/hello-galaxy
```

Open `examples/hello-galaxy/out/` to see the mod. Without Stellaris,
add `--reduced` to both commands to skip checks against game files.

## Build and test PDXtra

Run these commands from the workspace root with stable Rust, rustfmt and Clippy.
Building the compiler and running workspace tests require no game installation.
PDXtra embeds a pinned revision of
[our Stellaris rules fork](https://github.com/yeager-j/cwtools-stellaris-config)
for offline use. Run the submodule commands after cloning or when the source
or revision changes. The sync step updates the remote in existing checkouts.

```sh
git submodule sync -- crates/pdx-rules/cwtools-stellaris-config
git submodule update --init
cargo build --workspace
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
cargo run --bin pdx -- --help
```

GitHub Actions runs the Rust checks and standalone server sessions on Windows.
It runs the [VS Code tests](editors/README.md) on Linux. Run these checks and
the [IntelliJ IDEA tests](editors/jetbrains/README.md#verify-in-idea) locally
on macOS. The workflow has no hosted macOS job.

To check the editor projects without an editor, run the following commands
from the repository root with Python 3.9 or later.

```sh
cargo build --locked -p pdx-cli -p pdx-lsp
python3 crates/pdx-lsp/tests/sessions.py
```

Both editors use the [same authored projects](crates/pdx-lsp/tests/editor_project.py)
and the same debug server. One mod contains only plain files. The other links
plain events to modules in `src/resonance/`. The standalone sessions check
both UTF-8 and UTF-16 positions. Each editor compares definition locations,
completion lists and scope hints with the checked UTF-16 answers, including
changes made without saving. No test needs an installed game.

## Run the JetBrains plugin from the repository

See the [JetBrains setup and IDE checks](editors/jetbrains/README.md) for
IntelliJ IDEA 2026.1.4 or later.

## Run the VS Code extension from the repository

Use Node.js 24, stable Rust and VS Code 1.91 or later. Initialize the submodule as above.
From the repository root, run the following commands.

```sh
cargo build --locked -p pdx-lsp
npm ci --prefix editors
npm run build --prefix editors
code --extensionDevelopmentPath="$PWD/editors" /path/to/my-mod
```

In the development window, set **PDXtra › Server Path** (`pdxtra.serverPath`)
in User Settings to the absolute path of `target/debug/pdx-lsp` (`pdx-lsp.exe`
on Windows). Run **PDXtra: Restart Language Server**. An explicit path takes
precedence over the executable in `editors/bin/`. The extension never replaces
the selected file. Syntax highlighting for `.pdx` works even when the server
is missing or incompatible. For plain scripts, the extension uses the server's
project file list and applies the syntax grammar only to files that open as Plain Text.

Open the project root. The extension checks the first local workspace folder
with a root `pdx.toml`, a root `descriptor.mod` or a `.pdx` file anywhere
inside it. To leave plain game files to another extension, turn off
`pdxtra.plainGameFiles` in Settings. As with `pdx check`, the default entry
for project diagnostics is `src/mod.pdx`. The status bar
shows the server version, progress, and the game version or the reason for
reduced checks. See [editor tests](editors/README.md) for test instructions.

## Run the language server

Start `pdx-lsp` over standard input and output. After `initialized`, it checks
the project in the first workspace folder (or `rootUri`). It publishes diagnostics
with `textDocument/publishDiagnostics` for project scripts, localization files,
asset scripts, `.pdx` files and `pdx.toml`. It excludes vanilla, dependencies,
configured and recorded output directories, `out/` and plain files listed
in `project.exclude`. Open documents take precedence over disk until closed.

Clients that advertise `textDocument.synchronization.dynamicRegistration`
receive file patterns for `didOpen`, incremental `didChange` and `didClose`.
The patterns follow the project loader and work with any language id.
Other clients can use static incremental sync. Set
`initializationOptions.plainGameFiles` to `false` to limit document sync and
diagnostics to `.pdx` and `pdx.toml`. Saved plain files still supply project data.

Use `textDocument/completion` in a block or after an operator. For example,
`area = ` in a technology offers `physics`, `society` and `engineering`.
Inside `prerequisites = { }`, completion offers technology IDs from the
project and loaded providers. In `trigger` and `immediate`, completion offers
scope links and commands that match the current scope. When several scopes
are possible, suggestions include the commands for each and show their scope
requirements. Modifier blocks offer names from the applicable categories.
Each suggestion includes its kind and a text edit for the current token or
scope link. Simple `$key$` substitutions keep their delimiters.

Clients can request `textDocument/semanticTokens/full` for open project
sources. The server uses standard token types and the client's position
encoding. For example, `title = title_key` and `$title_key$` refer to a
localization key. In a `.pdx` file, `title = "title_key"` supplies inline
text. The editor theme determines the colors.

Use `textDocument/hover` on a field or command to see the active rule,
value requirements and current scope. Scripted calls show their parameters.
For example, `set_country_flag` requires a country even if the current scope
is a ship. Hover works with inline hints off.

Hover a localization key or a `$key$` reference to see the available text
by language. Replacement text takes precedence for its language. Conflicting
text in the same layer is omitted. The preview preserves game markup and
uses unsaved project edits.

Use `textDocument/inlayHint` to request current scopes in a range of an
open `.pdx` file or plain project script. A hint follows the opening brace
of a block that changes scope. The server omits uncertain scopes. Both
editors start with hints off. Use **PDXtra: Toggle Scope Hints** in VS Code
or **Navigate → PDXtra → Show Current Scope Hints** in JetBrains.

Use `textDocument/references` on a declaration or use. The server returns
known project locations, including uses of names from the game and mods.
Set `context.includeDeclaration` to `false` to omit declarations and keep
writes. An empty list means no known matches. Invalid positions return
`InvalidParams`. With plain files disabled, requests from `.pdx` files can
still find uses in saved plain files.

Clients that support `workspace.workspaceEdit.documentChanges` can use
`textDocument/prepareRename` and `textDocument/rename` on a project ID.
Preparation returns the exact range. Rename repeats the check, validates
the replacement and analyzes the result in memory. It returns one workspace
edit with the current version of each open buffer and a null version for
each checked file on disk. Apply the edit as one operation. If a version
changed, discard the entire edit and request it again.

Rename needs full checks and synchronized project sources. It refuses
uncertain uses, computed names, linked localization keys and conflicts with
the game or a dependency. Event IDs must keep their namespace. Files outside
the build, unavailable dependencies and suppressed diagnostics can prevent
a complete check. Rename never moves files.

Clients that support dynamic file watches also report project file
changes on disk. Restart the server after a Stellaris update to refresh game data.
The default position encoding is UTF-16. Clients that offer UTF-8 get UTF-8.

The initialization result reports `capabilities.experimental.pdxtraProtocolVersion`
as `1` and the server release in `serverInfo.version`. Clients that identify
the project root themselves can check `capabilities.experimental.workspaceIsProjectRoot`.
Set `initializationOptions.workspaceIsProjectRoot` to `true` to skip the search
for a manifest or descriptor in ancestor folders.
While Stellaris and dependencies load, the server sends `pdxtra/status` with
`{"reduced":true,"reason":"...","gameVersion":null}` and publishes local
diagnostics. Once the game loads, `gameVersion` contains its numeric version
as a string. Clients that support work done progress also receive `$/progress`.
After the full check the server sends `reduced: false`. If Stellaris is missing, checks stay local.

Edits cancel the current check. The server waits 10 ms after the last change
before starting another check. Test clients can send `pdxtra/waitForDiagnostics`
to wait for loading and pending checks to finish. The request returns `null`.
Cancel it with `$/cancelRequest` to stop waiting without stopping shared checks.

After building the workspace, run the scripted sessions with
`python3 crates/pdx-lsp/tests/sessions.py`. To measure edit latency, build
`cargo build --release -p pdx-lsp` and run
`python3 crates/pdx-lsp/tests/latency.py /path/to/1121692237`.
The tool opens a 50-file fixture, the supplied mod and a project that depends
on it. It edits an unsaved entry and times each version until publication.

## Check and build a project

```sh
cargo run --bin pdx -- check --project ./my-mod --json
cargo run --bin pdx -- build --project ./my-mod
```

Omit `--project` to search the current directory and its parents for the
nearest `pdx.toml` or `descriptor.mod`. Both commands read the local Stellaris
version and checksum on every full run. Set `STELLARIS_PATH` to the game directory
containing `launcher-settings.json`. When unset, PDXtra looks under
`steamapps/common/Stellaris` in the platform's default Steam library.
If the game is missing, projects with compiler dependencies get a warning
and reduced checks. Other projects report the searched path and exit with code 2.

Full runs use the selected rules to analyze vanilla and the mod. They read
`.txt` scripts under `common`, `events`, `flags`, `map`, `prescripted_countries`
and `unchecked_defines`, localization files under `localisation` and additional
files named by the rules. Under `interface`, `gfx`, `sound`, `music` and `fonts`
they parse `.gfx`, `.asset`, `.gui` and rule-selected `.txt` files. The inventory
records relative file paths without reading texture, mesh or audio contents.
It preserves spelling for display. Lookup ignores ASCII case and accepts
either slash and repeated separators. Sprite definitions also come from
`pdx_online_assets/interface`. A sprite texture ending in `.tga` can resolve
to a `.dds` file at the same path.

Full checks trace asset references to their files.

- Sprites can inherit textures or use a sprite sheet. Circular inheritance
  is an error.
- Every sound in a sound effect must resolve, including weighted choices.
  Audio paths start in the directory of the file that defines the sound.
- A model entity can omit `pdxmesh` or set it to `""` for no mesh. A named
  mesh must resolve to a definition in a `.gfx` file under `gfx/models` or
  `gfx/particles`. Its mesh file path starts at the game root. Bare mesh
  texture names match filenames under `gfx/models`.

Full checks cover unused local definitions too. The checker follows
vanilla and dependency definitions only when the project uses them. Any input
can supply a file. A missing file stops the build. The error points to the
local path or shows the chain from a project use through library definitions.
If only some definitions work, the checker warns at the use because the
result depends on load order.

For other scripts, the checker resolves references, checks calls into vanilla and expands
vanilla inline scripts. Mod scripts take precedence. Generated files keep
native inline calls so the game resolves them at load time. Diagnostics point
to mod files. The report includes the game version, checksum and analysis time.
A major or minor difference from `supported_version` in `descriptor.mod`
gives a warning. Patch differences are accepted.

The first full run saves vanilla facts and inline script text in
`~/.pdx/vanilla/`. **This cache is private to your machine. Do not commit
or share it.** You can delete it safely. The next full run rebuilds it.

Both commands reuse the cache for the same installation, game version,
checksum, rule revision and tool version. They check local rule contents and
the file inventory, script sizes and timestamps without opening the game scripts.
PDXtra analyzes the installation again if these change or the cache is
damaged. Checks continue if the cache cannot be saved.

Use `pdx check --no-cache` or `pdx build --no-cache` to skip both reading
and writing the cache for one run. If an edit preserves all file metadata,
delete the cache to refresh it.

Use `pdx check --reduced` or `pdx build --reduced` to skip reading the game.
A warning identifies the skipped checks. Reduced runs read plain files in
directories named by the selected rules, asset scripts, `.txt` files in
`common/scripted_variables/` and `common/inline_scripts/`, and localization.
Reduced runs retain field checks for rule-matched assets.
Both modes use the same [module tree](#modules). A project with only plain
files needs no entry. An explicit entry must exist. If neither an entry nor
a plain file exists, the command reports `missing-entry` and exits with code 1.

`pdx check` reports diagnostics without writing mod files. `pdx build` writes
generated scripts and copies plain files to `out/` by default. Copies keep their
paths and bytes, including `descriptor.mod`, scripts, localization, assets and files
such as `credits.txt`. If a copy and a generated script need the same path,
both commands report `output-conflict` with both sources before writing files.

Plain file discovery skips the entry directory (normally `src/`), `pdx.toml`,
hidden directories such as `.git/` and `.pdx/`, version control files, `out/`
and the configured, current and previously recorded build destinations.
For an entry at the project root, only the `.pdx` sources there are compiler inputs. To omit other files or whole
directories from plain file checks and copies, list literal project-relative
paths in `pdx.toml`. Use forward slashes and no wildcards. Exclusions
and output conflicts ignore differences in case and Unicode composition.

```toml
[project]
out_dir = "dist"
exclude = ["notes", "events/draft.txt"]
```

Set `project.out_dir` relative to the project root or use an absolute path.
For one build, `--out <dir>` overrides this setting. Relative command-line
paths start at the current directory. Changing destinations leaves the old
output in place and reports its location.

Keep the destination separate from the source directory, project and user
`.pdx/` directories, dependencies and Stellaris. A root-level entry allows
output in a project subdirectory. The compiler resolves symbolic links
when checking for overlap and rejects a link at the destination or a linked
directory inside it.

The first build needs an absent or empty directory. Later builds
use the record in `.pdx/builds/` to update or remove only unchanged output.
A manual edit or an unowned file that blocks an update stops the entire build.
Move the conflicting files aside and rebuild. If the record is lost, choose
an empty destination. The JSON `operation` lists the destination, created,
replaced and removed paths, the kept file count and refused paths with reasons.

Use `pdx build --discard-edits` to review edited output files before replacing
or removing them. Type `y` or `yes` to confirm. Press Enter to cancel. The build
asks only when it would discard edits. It still refuses unowned conflicts.
If a listed file changes, run the command again to review the new edits.
Standard input and standard error must both be terminals. With `--json`, the
list and question go to standard error and the report stays on standard output.

Each build locks its destination. A second build for the same destination
exits with code 4 and names the lock. Builds into different directories can
run together. The lock file stays on disk after the process releases it.

Keep the hidden `.pdx-write/<destination name>/` directory beside the output.
When the output itself is a mount point, the writer uses `.pdx-write/` inside
the output so file moves stay on that mount. This directory holds staged
files, backups and the recovery instructions. If a build is
interrupted during replacement, the next build for that destination restores
the previous output and ownership record before continuing. It reports
`output-recovered`. Move any conflicting edits aside and retry recovery.

After a successful `--out release` build, checks, copies and the language
server skip `release/` using its build record. You can omit it from `exclude`.

### Deploy to Stellaris

Run these commands from the project directory.

```sh
pdx deploy
pdx deploy --name echo --mod-dir "/path/to/Stellaris/mod"
```

Set defaults in `pdx.toml` if needed.

```toml
[deploy]
name = "echo"
mod_dir = "/path/to/Stellaris/mod"
```

Command options override these settings. Relative paths in the file start at
the project root. Relative command paths start in the current directory.
The name defaults to the project directory name and must be one path component.
By default, the command reads `gameDataPath` from Stellaris
`launcher-settings.json` and uses the `mod` folder there. To work without
a game installation, run `pdx deploy --reduced --mod-dir <dir>`.

Deployment runs the normal build first. It copies only the recorded files,
including the required `descriptor.mod`, to `<mod_dir>/echo/`. It writes
`<mod_dir>/echo.mod` with the absolute path for the launcher.
**Enable the mod once in the launcher.** Deployment leaves playsets alone
and does not start the game.

The folder must be absent or empty on the first deployment and the launcher
file must be absent. Later deployments use `.pdx/deployments/` to protect
edits and remove stale files. Changing the name or directory leaves the old
deployment in place. If installation fails, the new build stays available
and the previous mod and launcher file are restored together.
Use `--discard-edits` to review edits in both destinations in one prompt.
The JSON report lists `operation.build` and `operation.deployment`.
Deployment paths are relative to the mod directory.

### Clean recorded outputs

Run `pdx clean --dry-run` to preview the files and directories to remove or
keep. Add `--json` for the same paths under `operation.destinations`.
The preview needs no terminal and makes no changes.

Run `pdx clean` in a terminal to remove outputs. Previous destinations are
selected by default. The current build and deployment use the project
settings and defaults. If the launcher path is unknown, select deployments
manually. Type a number to toggle a destination, then press Enter on an
empty line to review the selection. Answer yes to confirm.

Cleanup removes owned files, including the launcher descriptor, and removes
directories only when empty. An edited file blocks its destination. Use
`pdx clean --discard-edits` to review and confirm the edits to discard.
Keep the writer state in `.pdx-write`. If it is unavailable, cleanup keeps
the record so you can reconnect the volume and try again.

### Build or deploy on save

Run `pdx build --watch` or `pdx deploy --watch` to start immediately and
repeat after saves. The command groups rapid saves and queues changes made
during an attempt. It watches project sources, plain files, assets,
`descriptor.mod`, `pdx.toml` and path dependencies. It skips destinations,
hidden directories and excluded paths. Restart to pick up Workshop changes.

A failed check leaves the last good output in place. Fix the source and save
again. If you edited an output, resolve the edit before the next save.
You cannot combine `--watch` with `--discard-edits`. Press Ctrl-C to finish
the active attempt and exit with code 0.

With `--json`, each attempt prints one line with the usual report and an
`exit_code` field. A zero game analysis time means the attempt reused the
loaded game data.

### Command reference

All commands accept `--project <directory>` and `--json`. Use `pdx --version`
to print the compiler version or `pdx <command> --help` for usage.

The project settings are `project.entry`, `project.out_dir` and
`project.exclude`. Analysis also reads `rules.revision`, `[rules.overrides]`
and `[dependencies]`. Reduced checks validate the dependency declarations
but skip loading the game and dependency files.

| Command | Additional options | Settings read from `pdx.toml` |
| --- | --- | --- |
| `pdx check` | `--reduced`, `--no-cache` | Project and analysis settings |
| `pdx build` | `--reduced`, `--no-cache`, `--out <directory>`, `--watch`, `--discard-edits` | Project and analysis settings |
| `pdx deploy` | `--reduced`, `--no-cache`, `--mod-dir <directory>`, `--name <name>`, `--watch`, `--discard-edits` | Project and analysis settings, `deploy.mod_dir`, `deploy.name` |
| `pdx clean` | `--dry-run`, `--discard-edits` | Project settings and, for recorded deployments, `deploy.mod_dir` and `deploy.name` |
| `pdx install [rules]` | None | `rules.revision` |

#### Command reports

The commands print diagnostics to stderr by default. Use `--json` for one
report on stdout. Ranges are zero-based UTF-8 byte offsets with an exclusive
end. Analysis diagnostics include an ordered `arguments` array, also available
as `data.arguments` in the language server. Each argument pairs its kind with
its value, for example `{"SuggestedKind":"technology"}`.
The `complete` field reports whether analysis finished. Full reports
include `game.version`, `game.checksum` and `game.analysis_seconds`. The time
covers loading or deriving the vanilla inputs for this run. Reduced
reports set `game` to `null` and `reduced` to `true`.

| Exit code | Meaning |
| --- | --- |
| 0 | Success, including warnings |
| 1 | Blocking diagnostics |
| 2 | Invalid arguments, project, rules, installation or dependencies, missing terminal for confirmation, or watch startup failure |
| 3 | Analysis failure |
| 4 | Build, deployment, cleanup or rule installation failure |
| 5 | The user declined confirmation |

### Suppress a finding on the next line

In a `.pdx` or plain game script, put the diagnostic code above the line
that needs an exception. You can add a reason after `--`.

```pdx
# pdx-ignore-next-line unknown-field -- The game supports this field ahead of the rules.
new_field = yes
```

The comment hides every finding with that code that starts on the next
physical line. Blank lines count. Other codes and later lines inside a
block are still checked. Suppressed findings do not block a build or appear
in the editor. The `suppressed` field in the JSON report counts them.
Plain files keep the comment when copied. Corpus checks ignore these comments.

A missing, unknown or protected code gives an `invalid-suppression` warning.
The compiler protects parser diagnostics, suppression warnings and errors
in module declarations, registry markers and output names or paths.
If nothing matches, the comment gets an `unused-suppression` warning.

### Modules

The default entry is `src/mod.pdx`. To change it, set a project-relative path
in `pdx.toml`. Keep sources outside `out/` and hidden directories.

```toml
[project]
entry = "src/galaxy.pdx"
```

Declare each module where its content belongs in the build order.

```pdx
# src/galaxy.pdx
module = resonance

# src/resonance.pdx
module = technologies

# src/resonance/technologies.pdx
tech_resonance: technology = {
    area = physics
    tier = 2
    category = { particles }
    cost = 2000
    weight = 10
}
```

The entry looks for modules beside itself. Each module looks for children
in a directory with its own name. The build visits each child before it
continues with the next item in the parent. The entry writes its own events
to `events/galaxy.txt`. Each top-level module names the files for its whole
subtree. The example writes `common/technology/resonance.txt`.

Set `output_name = zz_resonance` in `src/resonance.pdx` to write
`common/technology/zz_resonance.txt` and `events/zz_resonance.txt` if the
module also defines events. The entry can set its own name. Choose a unique
file name without the extension, valid on Windows and macOS. Game IDs and
localization keys stay the same.

A `namespace = resonance` declaration goes before the events. An inline
call that only declares namespaces moves there too. If the call also assigns
variables or defines events, it stays in source order. Put such a call
before the first event that needs its namespace.

Scripted variables such as `@cost = 2000` stay local to their source file.
The build includes the declarations in each generated file that needs them.

A `.pdx` file under the entry directory that no declaration reaches gets
an `outside-build` warning. The editor still shows syntax errors in that file.
Its definitions stay out of the index and the build.

### Flag declarations

Declare a flag at the top level of a `.pdx` module to let any file in the
project read it without a setter. The declaration adds no script to the build.

```pdx
country_flag = echo_heard

heard_echo: scripted_trigger = { has_country_flag = echo_heard }
```

A reader or setter that uses another kind gets a `flag-kind-mismatch` error.
If the name also belongs to a planet flag, add `planet_flag = echo_heard`.
For names without declarations, setters still supply the known flags.

### Event scope declarations

In a `.pdx` module, declare the scope an event needs in any slot from
`from` through `fromfromfromfrom`. Each slot is independent. For example,
an event can declare only `fromfrom = country`.

```pdx
ship_event = {
    id = resonance.1
    from = system
    is_triggered_only = yes
    hide_window = yes
    trigger = { from = { is_inside_nebula = yes } }
}
```

The checker uses the declared types in the event body and infers the other
slots. It checks each event effect and on-action list against the declarations.
A `scopes` override supplies the named slot. An unknown type leaves only that
slot unchecked. The build omits the declarations and keeps scope links such
as the `from` block in the trigger.

### Scope casts

In a `.pdx` module, use `as` to assert the type of a scope for one block.
For example, if the checker cannot infer the type of `from`, write the
following in a trigger.

```pdx
from as country = {
    is_nomadic = no
}
```

The checker uses `country` for `THIS` inside the block. It trusts the
assertion and leaves `FROM` unchanged. An unknown type or a cast on a
non-scope key is an error. A cast that repeats the known type gives a
warning. The generated script contains only `from = { is_nomadic = no }`.

If you put a cast inside a parameter guard, balance the braces inside
that guard. The compiler copies unbalanced guards verbatim and rejects
casts in them.

### On-actions

Add events to a game or dependency hook by writing its name directly in
a module. Use the `on_action` marker to declare a custom hook.

```pdx
on_entering_system = { events = { resonance.1 } }

resonance_signal_found: on_action = {
    random_events = { 50 = resonance.1 150 = 0 }
}
```

The first hook supplies a ship, a system in `FROM` and a country in
`FROMFROM`. In a weighted list, `0` means no event fires. For a custom hook,
the checker compares each `fire_on_action` call with the events in all its
blocks. For example, a ship can supply the system required by `resonance.1`
with this effect.

```pdx
fire_on_action = {
    on_action = resonance_signal_found
    scopes = { from = solar_system }
}
```

The build writes each block to `common/on_actions/<output_name>.txt` in
source order, visiting child modules where they are declared. Stellaris
combines contributions from separate files.

### Event target declarations

Declare a saved event target at the top level of a `.pdx` module when
the checker cannot see the event chain that supplies it.

```pdx
event_target = { name = signal_world scope = planet }
```

The checker uses this type for reads throughout the project, including
hand-written files. It checks both `save_event_target_as` and
`save_global_event_target_as` against the declaration. Each name can have
one declaration. The declaration emits no script. Undeclared targets keep
their inferred types and overwrite warnings.

### Marked definitions

The marker selects the registry kind. The rules give the first output
directory, the extension (default `.txt`), and any enclosing blocks. For
example, these definitions share a `spriteTypes` block in
`interface/<output name>.gfx`.

```pdx
GFX_probe_icon: sprite = { texturefile = "gfx/interface/icons/probe.dds" }
GFX_pulse: sprite.framed_animated_sprite = {
    texturefile = "gfx/interface/icons/pulse.dds"
    animation_rate_fps = 5
}
```

The first sprite uses the first key in rule order, `spriteType`. The second
selects `frameAnimatedSpriteType`. The compiler writes each ID into `name`.
If you supply that field, its value must match the ID. Keep the native
form for events, such as `country_event = { id = probe.1 ... }`.

A fixed file name overrides the module name. For example, alerts go to
`common/alerts.txt`. When one definition owns a file, its ID names the
file and its fields go directly in the file. A nested swap belongs inside
its parent. Kinds without an output directory cannot use a marker.

### Compiler dependencies

Declare installed mods in `pdx.toml` to check references and expand inline scripts.

```toml
[dependencies]
gigastructures = { workshop = "1121692237" }
partner = { path = "../PartnerMod" }
```

Use one source per name. A path points to a playable mod directory relative to
`pdx.toml`. Absolute paths give a warning because they depend on the machine.
Workshop IDs are quoted digits. PDXtra checks local Steam libraries under
`steamapps/workshop/content/281990/<id>` and never downloads mods.

Full checks analyze each dependency against vanilla. They ignore dependencies
listed in `descriptor.mod` and nested `pdx.toml` files. Dependency diagnostics
and files stay out of the report and build output. Entry order has no effect.
When two dependencies disagree on a scripted trigger or effect signature,
each call gets a warning and only shared requirements apply. If dependencies
supply different bodies for the same inline script, PDXtra warns at the call
and skips expansion. A project-local body always takes precedence.

A missing dependency gives an error at its entry and blocks output with exit
code 2. Independent checks still run. Reduced checks skip dependency analysis.

### Scripted variables and inline math

Files under `common/scripted_variables/` define global constants. An assignment
such as `@cost = 2000` in another file overrides that name only in that file.
Inline scripts use the caller's variables after parameter substitution. The
build copies each top-level constant to the script files that use it.
If a child assigns the same name, the build restores the parent’s value when
the parent resumes.

The checker applies field rules to resolved values, including numeric ranges.
Inline math such as `@[ cost * 2 ]` accepts `+`, `-`, `*`, `/`, `%`, parentheses
and absolute value bars. The escaped form `@\[ ... ]` also works. The checker
defers unresolved parameters and reports missing variable names only in a
complete project.

### Inline English text

In a `.pdx` module, quote English text in a field whose rule expects a
localization key. Leave an existing key unquoted. For example, a quoted
`"tech_name"` displays the words `tech_name` even when that key exists.

```pdx
country_event = {
    id = resonance.1
    is_triggered_only = yes
    picture = GFX_evt_space
    title = "The Hum Returns"
    desc = resonance.shared_desc
    option = { name = "Fascinating." }
    option = { name = "Ignore it." }
}
```

The build replaces each quoted value with a key. It writes the English
entries in key order to `localisation/english/<output name>_l_english.yml`.
Changing the output name or editing the words keeps the keys the same.

| Field | Generated key |
| --- | --- |
| Event title | `<id>.name` |
| Event description, including conditional `desc = { trigger = { ... } text = "..." }` | `<id>.desc` |
| Event option name, including conditional names | `<id>.a`, `<id>.b`, …, `<id>.z`, `<id>.aa`, by option position, counting options with existing keys |
| Tooltip | `<id>.custom_tooltip` |
| Other localization fields | `<id>.<field>` in lowercase for the field. Nested `text` uses its enclosing field. |

Repeated inline values with the same key in one definition add `.2`, `.3`
and so on in source order. If the rule adds a prefix or suffix to the
script value, the localization file uses the resulting full key.
Reordering options can change which choice a translation describes.
Text inside a trigger or effect block argument uses the caller’s ID.
An explicit game keyword such as `design = "last_created_design"` keeps
its literal meaning.

Write game markup, scope commands and substitutions directly in the text.
For a line break use `\n`. In a complete project the checker looks up simple
references such as `$tech_name$` and `$resonance.1.name$`. Unknown uppercase
placeholders such as `$VALUE$` and positional values such as `$1$` can come
from the game and pass through unchanged. The checker also leaves names
supplied by `description_parameters` unchanged.

When moving an event from `.txt` to `.pdx`, remove the quotes around keys
you want to keep.

### Translations and pinned keys

Use a language block to supply one or more translations. Write each language
once, without the `l_` prefix, and quote its text. English is optional.
For example, these fields can replace the title and options above.

```pdx
title = {
    english = "The Hum Returns"
    french = "Le bourdonnement revient"
}
option = { name = { key = resonance.1.listen english = "Listen." } }
option = { name = "Ignore it." }
```

Use `key` to pin the key written in the script for a title, option or
tooltip. The pinned option keeps `resonance.1.listen` when moved. It gets
no position suffix, but it still counts as the first option. The second
option gets `resonance.1.b`. A pin cannot reuse a key another field generates.
Native blocks such as `set_name = { key = existing }` keep their meaning.

The build writes only the supplied translations. A hand-written file can
add another language for the same key. For the same key, language and layer,
identical text keeps the hand-written entry alone. Different text gives a
conflict at both sources.

### Localization by definition ID

In a marked definition, you can also set keys that the game derives from
the ID. For example, a technology uses its ID for the name and adds
`_desc` for the description.

```pdx
tech_resonance: technology = {
    name = "Crystal Resonance Theory"
    desc = tech_resonance_shared_desc
    area = physics
    tier = 2
    category = { particles }
    cost = 1000
    weight = 50
}
```

The build omits these two added fields from the script. It writes
`tech_resonance` in English and links `tech_resonance_desc` to
`$tech_resonance_shared_desc$` in each language that supplies the shared
key. Generated files use `localisation/<language>/<output name>_l_<language>.yml`.
Writing `name = tech_resonance` checks that the key exists without
generating a translation. Omit the field to use the usual rule checks.
Both added fields accept language blocks, such as `name = { french = "Nom" }`.
The game fixes their keys, so these blocks cannot contain `key`.

The available fields come from ID patterns on the kind and its matching
subtypes. Native fields keep their meaning. For example, a decision keeps
`name` and `desc` in the script.

### Localization checks

In a complete project, localization fields require a usable key in any
language. Quoted values in plain script are keys too. A library that supplies
only an incomplete entry gives a warning. Conflicting translations in the same
language and layer point to both entries. The ordinary and replacement layers
are independent.

The checker substitutes the definition ID for `$` in localization patterns
on its kind and matching subtypes. Missing required keys are errors. Unmarked
patterns give warnings and optional patterns are silent. The corpus report
counts missing vanilla keys for all three options by kind.

### Scripted triggers and effects

The checker infers a script signature from each native body, including
definitions with a registry marker in a `.pdx` file. For example, this
effect requires a country in `THIS` and a technology ID in `TECH`.

```pdx
probe_grant_tech = { give_technology = { tech = $TECH$ message = no } }
```

In a `.pdx` module you can write the signature instead.

```pdx
scripted_effect grant_resources<country>(ENERGY: float = 100, MINERALS?: float) {
    add_resource = { energy = $ENERGY$ }
    [[MINERALS] add_resource = { minerals = $MINERALS$ } ]
}
```

Call it with `grant_resources = { ENERGY = 50 }` or `grant_resources = {}`.
The compiler writes the definition to `common/scripted_effects/` and inserts
`$ENERGY|100$` at each use without a native default. A signature default
allows omission. A question mark allows omission without supplying a value,
so guard the use or give it a native fallback. All other listed parameters
are required, even if the body supplies a fallback. A presence test checks
the argument the caller supplied. A default does not activate the test.

Use `scripted_trigger` for a trigger. The first unnamed scope specifies
`THIS`. For example, `<country | planet, from: system>` accepts either a
country or a planet and requires a system in `FROM`. The checker infers
omitted scopes and parameter types. List every parameter, including names
used only in presence tests. A parameter type can be `int`, `float`, `bool`,
a game kind such as `technology` or `country_flag`, `scope<planet>`, `token`,
`string`, `text`, `localization_key`, `trigger<planet>` or `effect<planet>`.

In a native or marked definition, a default makes a parameter optional at that use.
Inside `[[ENERGY] ... ]`, a use of `$AMOUNT$` requires `AMOUNT` when
the caller supplies `ENERGY` with a value other than `no`. Omitting it or
setting it to `no` selects `[[!ENERGY] ... ]`. If `$ENERGY$` appears only
inside its positive region, the caller can omit it. When two uses can occur
together and require incompatible types, both get a `parameter-conflict`
error even if the script has no callers.

The analysis follows calls to local and library definitions until their
requirements stop changing. It tracks `THIS`, `ROOT`, `FROM` and `PREV`
separately. A scope link restricts its input. In `$OWNER$ = { ... }`,
commands constrain `OWNER` and `PREV` refers to the enclosing scope.
An optional region can supply parameter types without restricting the
caller's scope.

The checker combines alternatives in `OR` and follows the selector of a
`switch` or `inverted_switch`. When a branch limit contains only a literal
`is_scope_type` test, the checker infers the two paths separately. For
example, a megastructure branch with a starbase fallback permits either
type in `THIS`.

At each call the checker tests every known slot independently. A mismatch
points to the call and the use that set the requirement. A library call
names the source of the signature. Unknown slots leave the other checks
active. For example, `probe_grant_tech = yes` and `probe_grant_tech = {}`
both omit the required `TECH` argument in the example above. Calls with
no required arguments accept `yes` and `no`.

The checker reports missing, unknown, duplicate and mistyped arguments.
It suggests a near spelling and links a duplicate to the first occurrence.
It checks reference kinds when the project has complete reference data.
A relative scope argument such as `prev` is evaluated where the body
uses it, including through forwarded arguments.

A call can supply all or part of a name. For example, this call makes
`affluence_emporium_can_build` known to country flag readers in other files.

```pdx
probe_mark = { set_country_flag = $BUILDING$_can_build }
probe_mark = { BUILDING = affluence_emporium }
```

The checker follows forwarded names until it reaches a cycle. It checks
each complete name against its required kind and each constructed command
in the scope where the body uses it. An unknown name such as `tech_9z`
in `has_technology = tech_$TIER$` points to the argument `TIER = 9z` and
identifies the body use or the library that supplied the pattern. For
dynamic flags, the part before `@` identifies the flag family. The checker
defers names with unknown arguments and forwarded names that would exceed
4,096 fragments. This bounds repeated substitutions such as `$N$$N$`.

In a `.pdx` module, pass a block or quoted script to a trigger or effect
parameter. The compiler uses the written or inferred signature to decide
which blocks to quote. This also works for calls to vanilla scripts.

```pdx
scripted_effect at_capital<country>(ACTION: effect<colony>) {
    capital_scope = { $ACTION$ }
}

visit: scripted_effect = {
    at_capital = { ACTION = { set_planet_flag = visited } }
}
```

The call emits as `at_capital = { ACTION = "set_planet_flag = visited" }`.
The compiler writes the script on one line and escapes each inner quote
as `\"`. Keep each string inside the block on one line. Other block values
keep their usual meaning. In plain files, only quoted arguments supply
script.

The compiler checks the script in each scope where the body inserts it. If the
caller uses `set_country_flag`, the error points to that command in the
block or quoted text and to `$ACTION$` in the body. A syntax error in one
argument does not stop checks on the others. As in ordinary script,
unknown names require complete reference data.

## Select a rule revision

Projects use the bundled Stellaris 4.6.0 rules by default. To pin a revision
from [our rules fork](https://github.com/yeager-j/cwtools-stellaris-config),
put its full commit hash in `pdx.toml`.

```toml
[rules]
revision = "9296c55fd21ec9535fdddc3b02cb47a5be4406fc"
```

In an editor, select **Download this rule revision** on the missing revision
in `pdx.toml`. The language server downloads rules only when you run the
quick fix. You can cancel the download. After installation the server checks
the project again without changing the pin.

Run `pdx install` or `pdx install rules` in the project. Both accept
`--project <directory>` and `--json`. With no pin or an installed revision,
the command reports why it skipped the download and exits successfully.
It never edits `pdx.toml`. Only installation downloads rules. A missing or
rejected pin stops `pdx check` and `pdx build`.

The installer checks the downloaded rules before moving `config/` and
`script-docs/` together into `~/.pdx/rules/<lowercase hash>/`. For offline
use, place both directories there manually. Set `PDX_RULES_DIR` to change the
store. Download or write failures return exit code 4.

To use a trusted mirror, set `PDX_RULES_URL` to a base URL serving GitHub-style
tar.gz archives at `<base>/<lowercase hash>`. The default is
`https://codeload.github.com/yeager-j/cwtools-stellaris-config/tar.gz`.
The installer makes one request with a 60-second timeout. Set
`PDX_RULES_TIMEOUT_SECS` to change it. To test a real download from GitHub,
run this optional test from the workspace root.

```sh
cargo test -p pdx-cli --locked --test install install_real_revision -- --ignored --exact
```

The highest stable version
under `script-docs/` estimates the target game version. An unknown rule
version or a major or minor mismatch with `supported_version` in
`descriptor.mod` gives a warning. Patch differences are accepted.

## Correct a scope for one project

While waiting for a corrected rule revision, add a scope override to
`pdx.toml`. For example, if your revision gives `FROM` the type `species`
inside army resources and the game supplies a country, write

```toml
[rules.overrides]
"army.resources" = { from = "country" }
```

Start the quoted path with the exact rule body name. Use `"army"` for
the whole body or add a dot for each literal field. The path applies to
every matching declaration and every definition that uses it. Paths do
not follow aliases or accept wildcards.

Set one or more slots to scope names from the selected rules. You can use
`this`, `root`, `from`, `prev` and repeated names such as `fromfrom` and
`prevprev`. Other slots keep their types. Overrides emit no script and
leave cached vanilla facts unchanged.

An unknown path, slot or scope type is an error. Changing `rules.revision`
keeps the overrides. Remove an override when the checker warns that all
its types already match. The bundled rules already supply `country` in
the example above.

## Use a local pdxscript-rs checkout

The workspace pins the parser to a Git commit. To test changes in both
repositories, add this section to the ignored file `.cargo/config.toml` at the
workspace root. Set `path` to the directory containing the parser's `Cargo.toml`.

```toml
[patch."https://github.com/pdx-foundry/pdxscript-rs"]
pdxscript = { path = "/absolute/path/to/pdxscript-rs" }
```

Run `cargo test --workspace` without `--locked` so Cargo can record the local
source in `Cargo.lock`. Check the path with `cargo tree -p pdx-cli`.

Before committing, remove the patch section and run `cargo test --workspace`
again to restore the Git source. Check `git diff -- Cargo.lock` for any
remaining local changes.

## Check the local corpus

Run `cargo run --release --locked -p pdx-corpus` to print the Stellaris version and
checksum and each mod's Workshop ID, installed manifest ID and descriptor
version. Ancient Cache of Technologies is a read-only dependency.

The command uses the default Steam library. For another library, set
`STELLARIS_PATH` to its `steamapps/common/Stellaris` directory. The mods
must be installed in the same library. Workspace tests use synthetic files.

For each input, the report shows the time to read `.yml` files under
`localisation/` and counts distinct usable keys per language across both
ordinary and replacement files. Only sections with a language marker in
the filename count.

The runner extracts IDs, subtypes, script signatures, name patterns,
complex enum members, script-set names, localization keys and languages,
global scripted variable forms, inline script paths and saved target facts
once from vanilla and supplies them to all
four mods. Acquisition of Technology and Ancient Cache
of Technologies: Override also receive the facts of Ancient Cache of
Technologies. The dependency contributes no baseline rows. The report includes the time to extract vanilla facts.
For each mod it counts variable uses after expansion that only vanilla
can resolve. Libraries supply each variable's name and, when known, its form
(integer, float or other). Checks that need the exact value, such as a range,
are deferred.

For every input, including the read-only dependency, the report counts files,
asset declarations per kind and references from sprites, entities, meshes, sound
effects and sounds. Duplicate declarations count separately. A reference
counts even if its target is missing.

The command parses asset scripts and `.txt` files under `common`, `events`, `flags`, `map`,
`prescripted_countries` and `unchecked_defines` for vanilla and the four
checked mods. For each input it reports how many files match at least one
registry kind or supply global variables, how many match neither, and how many
definitions it found per kind. `Events with known FROM` counts distinct local
event IDs whose first `FROM` has a known type at every visible call. The checker
uses on-action declarations and event effects in the current project. A call
from another event passes that event's `ROOT` as `FROM` and shifts its existing
`FROM` slots one step. Other effect calls pass `THIS`. Explicit `scopes` entries
override the corresponding slots. A missing caller or an unknown input leaves
that slot unchecked. The checker tests commands against each possible caller
type. On-actions also check the event kinds in `events` and `random_events`,
including events supplied by libraries. A scopeless event accepts any target.
A carrier event accepts planets, ships and colonies. A planet event on a
colony action still reports an error because the colony can be on an arkship.

The `Event target reads` line counts each checked read once by its expanded
location and name, including reads supplied by script arguments. Repeated
calls and loop iterations contribute types to the same read. A known read
has one or more possible types. Each command must accept all of them.
A `scope-mismatch` lists only the types that fail. If no save can reach
a read and the inputs are known, the checker reports `unknown-reference`
at the name. An uncertain read gives no target diagnostic. When reference
checks are disabled, missing reads count as uncertain.

A local target takes the last save on each path. Branches join after their
effects. Scripted effects return changes only to the caller. The event
trigger runs before `immediate`. Display fields and each option see its
results, and `after` sees the possible option results. An event fire passes
a snapshot of the targets at the call, even with a delay. On-action entries
receive independent snapshots. An engine hook with no script caller starts
a new chain. If the checker cannot establish the incoming targets, as in
an event with no visible caller, a definite save can still establish a type.

A global target normally includes every save of its name across the project
and libraries. A conflicting local and global type leaves the read uncertain.
When two saves in the same store can occur in order with incompatible types,
`event-target-overwrite` warns at the later save and points to the earlier one.

An event can reuse a global name for a new selection. If `immediate` clears
it on every path, subsequent reads in that window use the types saved after
the clear. This includes display fields, options and `after`. A clear guarded
only by a positive existence test of that same name also qualifies. The test
can be a single scripted trigger. Without a refill, the normal global rule
applies. Copies retain the type at the time of the copy.

This rule assumes that other windows cannot change the selection while the
player chooses an option. An undelayed fire can still interrupt the caller.
If the fired event, its scripts or its on-actions can write or clear the name
before the next statement, the checker uses the full set again. A positive
fixed delay and an option awaiting selection cannot interrupt the caller.
A new event always starts without its caller's reset. These are analysis
assumptions. The checker does not simulate simultaneous player or AI choices.

The report also counts distinct local members of each complex enum
after inline script expansion. The checker skips asset directories for
these enums and checks membership only when the project or a library
supplies members.
The inline script report counts expansions (including nested calls),
distinct source sites expanded at least once, unresolved calls by reason,
and definitions inserted by calls. The corpus runner supplies only the paths
of external inline scripts, so it expands only local scripts. The report counts calls to
scripts known only by their external paths separately from missing scripts.
Each call in a project file can nest up to 896 levels deep and perform
up to 4,096 expansions including nested calls.
If deeper calls exceed the parser's block nesting limit, the checker retries
the file once with the previous 512-call limit to preserve other definitions.
Unresolved calls keep their enclosing block uncertain for required fields.

The command counts each event and technology subtype separately and reports
how many events are both triggered and hidden. Duplicate declarations count
separately. It checks that each lossless tree reproduces the original bytes,
including comments and whitespace. For files accepted by the previous parser,
it compares both complete owned documents, including repairs and spans.
The baseline records invalid UTF-8 and byte differences at the first differing
line, and document differences at line 1. The command reports lossless parse
time per input, total elapsed time and peak memory. If an identity differs,
it reports `inputs changed` and skips comparison for that input. New, missing
or unclassified diagnostics fail the check. The report counts rows by class
for each input.

The two `Script inference` lines report counts and percentages for the
inferred `THIS` of local trigger and effect declarations. A narrowed scope
has a known set of permitted types. An unrestricted scope permits every
type. An unknown scope means the requirements could not be determined.
The separate `Script verification` lines count local definitions reached by
at least one call with a known `THIS`. Each definition counts once. The
contradiction count includes calls to local and library definitions. A call
that violates several scope requirements counts as one contradiction.
For each mod, `Calls using vanilla name templates` counts direct calls that
apply at least one name pattern from vanilla. A call counts once even if
it constructs several names.

### Seeded reference and scope mutations

The default command checks baselines and runs mutations. For a read-only
baseline comparison without mutations, run
`cargo run --release --locked -p pdx-corpus -- --baseline-only`.
To skip baseline comparison and run only mutations, use the following command.

```sh
cargo run --release --locked -p pdx-corpus -- --mutations-only --seed 81
```

The default seed is 81. Use another unsigned 64-bit integer to sample other
sites. For vanilla and each checked mod, the runner sorts resolved sites by
expected kind (including subtype), path and byte range, then selects one
site per kind. The `scripted-call` family samples scripted trigger and effect
keys separately. The `complex-enum` family samples one reference per enum,
excluding declarations, values that also accept any scalar, and edits that
change several references at once. The `flag-reader` family samples one
reader per value set and edits the name before any `@` scope suffix.
Setters in the project, vanilla or dependencies supply names. Reads and
clears do not. The `event-target` family edits only the name in a typed
`event_target:name` read whose incoming connections are known. An unknown
caller could supply the changed name, so such reads cannot test absence.
The `scripted-name` family changes a scalar argument that builds a resolved
name, such as the tier in `tech_$TIER$`. It samples by the kind of the
completed name and skips arguments shared with a setter.
The `scripted-variable` family samples one use per input, including names
in inline math. It edits only the name, preserving the `@` and operators.
The `localization` family edits a resolved key in a script value. It leaves
translation files unchanged. The `sprite-name` family edits a resolved sprite
reference for each eligible sprite kind or subtype. The `sound-effect-name`
and `entity-name` families edit references to sound effects and model entities.
The `file-name` family edits a resolved file value and expects `missing-file`.
Each family uses the same seed independently.
A reference is skipped if its rule also accepts any text or an icon, if its
call argument also declares the definition, or if the argument supplies several
definition references. The sample then uses another site of the same kind.
The runner uses the same vanilla and dependency facts as the baseline
check. Existing errors from missing dependencies do not count as new diagnostics.

Each reference edit appends an unused suffix to one ID in memory. Inline references
must have a literal spelling in the script or a call argument. The runner
compares each edit with the original diagnostics for that input and restores
the text after each check. Exactly one new diagnostic must point to the
edited site, including the script location attached to an inline call.
The expected code is `missing-file` for file names and `unknown-reference`
for other references.

The `scope` family reports the share of scoped trigger and effect keys with
a known `THIS` before sampling. For each category it selects one literal key
and a different rule with the same value form that rejects every possible
type of `THIS`. Replacements preserve the scope inside nested blocks.
The runner retries another site if no replacement fits. The run fails
if either category has no eligible edit for an input. The edit
must add exactly one `scope-mismatch` at the changed key. The report shows
both names and the elapsed time for this family.

The `scope-value` family replaces one known target per input with a link
that accepts the current scope and returns a type outside the required
scope or group. The edit must add exactly one `scope-mismatch` at the value.
When `THIS` is unknown, only links that accept every input qualify.
The runner skips unknown results, unrestricted targets and ambiguous forms.

The `scripted-scope` family changes a scripted trigger and a scripted effect
call in each input to a different definition of the same kind. The new
signature must reject every known type of `THIS` without changing argument
requirements, changing name patterns or restricting another slot. The edit
must add exactly one `scope-mismatch` at the call. The sample excludes relative scope arguments
whose meaning could change in the new body.

The first edit per family and input must also give the same diagnostics in a
fresh engine. For each input, one engine applies and restores edits in seed
order. A worker checks the first edits independently using the original files,
rules and library facts. A fresh engine can use up to eight threads to check
files in a large project.

With at least eight available CPU threads, the runner can check two inputs
at once after exporting the facts their checks need. The report stays in
input and seed order. Each input's mutation time covers site selection,
edits and fresh checks. These times can overlap. To compare runs, use the
final `Time` line, which also includes loading and initial analysis.
Hosted CI uses synthetic tests. Writing baselines skips mutations.

Review exceptions in `crates/pdx-corpus/known-mutations.txt`. Each row
names a Linear ticket, the original ID and the exact failing report.
The runner still edits these sites and prints their results. A different
failure or a new site fails the run. Remove the row when the check passes.

### Update the baseline

Run `cargo run --locked -p pdx-corpus -- --write-baseline` to regenerate
`crates/pdx-corpus/baselines/*.json`. Set `PDX_BASELINE_DIR` to use another
directory for reading and writing baselines. Matching rows retain their
reviews. For each new row, replace the null class with `input-defect`, `rule-defect` (set
`link` to the upstream GitHub pull request) or `tool-defect` (link the Linear
issue). Use `unresolved` only when engine evidence is needed to decide
whether the rule or the script is wrong. Set `link` to the Linear research
issue. Without that link the check fails. Never use this class by default.

Use `other-mod` when a script supports another mod on purpose and the checked
input does not load that mod. When an installed mod defines the name, set `link`
to its Workshop page. When the mod is only assumed from comments or names, set
`link` to the Linear issue instead.

A release requires zero error-level rows classified as `unresolved`,
`tool-defect` or `rule-defect`. The local corpus check allows these rows
with the required links. The release check is planned for M15.

Keep source and localized text out of the files. Run the check again
and obtain owner approval for each cause of added rows before merge. One
approval covers all rows of that cause. Keep input updates
separate from code changes and regenerate them with the unchanged tool.

## Check CWT syntax

Download the [cwt-lint v0.3.0 executable and SHA256SUMS](https://github.com/pdx-foundry/pdxtra/releases/tag/cwt-lint-v0.3.0)
for Linux x86-64, macOS Apple silicon or Windows x86-64. No game, Rust
installation or bundled rules are needed. Verify the download against SHA256SUMS.
On Linux or macOS, rename the file to `cwt-lint` and run
`chmod +x cwt-lint && ./cwt-lint config/`. On Windows, run
`.\cwt-lint-windows-x86_64.exe config\` from PowerShell.

The command reads all regular `.cwt` files recursively and resolves names across
files. Missing references warn. Errors return 1. Invalid arguments, unreadable
input and directories without rules return 2. GitHub Actions gets file and line
annotations when the input path is relative to the checkout.

To include the [shared plugin rules](https://github.com/DragonKnightOfBreeze/Paradox-Language-Support/tree/0b3ece4ae4afb7f44e3ee3f75b8c31a4947cd6fe/cwt/core)
used by the pull request check, run these commands from the config repository.

```sh
git clone --filter=blob:none --sparse https://github.com/DragonKnightOfBreeze/Paradox-Language-Support.git ../pls
git -C ../pls sparse-checkout set cwt/core
git -C ../pls checkout 0b3ece4ae4afb7f44e3ee3f75b8c31a4947cd6fe
./cwt-lint config/ --core ../pls/cwt/core
```

On Windows, use `.\cwt-lint-windows-x86_64.exe` for the last command.
The linter reads the top-level CWT files in core and resolves references against
both sets of rules. It warns when a local single alias, type declaration or type
body also exists in core. Each warning gives both locations and says whether
the definitions match. Comparison includes options and rule order, and ignores
ordinary comments and formatting. Review differences before removing an override.
Omit `--core` to check only local files.

### Release a new version

Build each platform from the same commit with
`cargo build --release --locked -p pdx-rules --no-default-features --bin cwt-lint`.
This build skips the submodule. Run `cargo test --locked -p pdx-rules --no-default-features`.
Keep the asset names from the previous release, generate `SHA256SUMS` with
`shasum -a 256 cwt-lint-*` and publish the files under a new `cwt-lint-vX.Y.Z` tag.
Update the tag and Linux SHA-256 together in the config repository's
`.github/workflows/cwt-lint.yml`. Test the new pin on a fork pull request.

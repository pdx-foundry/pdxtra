# PDXtra for JetBrains

Use a JetBrains IDE with the built-in LSP client and TextMate Bundles enabled.
The minimum build is IntelliJ IDEA 2026.1.4 (IU-261.26222.65). Open the mod
root as a trusted project. The plugin looks for `pdx.toml`, `descriptor.mod`
or a `.pdx` source.

## Choose a language server

On Apple Silicon macOS and x64 Windows, a plugin built with release data
offers the matching `pdx-lsp` on first use and after an update. Choose
**Download** to install it or **Not now** to keep syntax colors only.
You do not need a standalone compiler. To try later, open **Tools → PDXtra
Status and Settings** and choose **Use matching pdx-lsp**.

The plugin checks the whole executable against its embedded SHA-256 hash
before installation and each launch. It keeps earlier downloads under
`pdxtra/servers` in the IDE configuration directory. If a download fails,
choose **Retry** or **Change server path**. The plugin can use a verified
compatible copy while offline. Without one, syntax colors remain available.

A **Server path override** takes priority. If the server is incompatible,
correct the path or choose **Switch to managed pdx-lsp**. The plugin clears
the override only after it has the verified matching copy. It leaves your
executable, standalone tools and project pins in place.

## Run from source on macOS

Quit the target IDE first. Set `PLUGINS` to its plugin directory. The build
uses the IDE's bundled JDK and copies the shared grammar into the plugin.

```sh
git submodule update --init
cargo build --locked -p pdx-lsp -p pdx-cli
IDEA="/Applications/IntelliJ IDEA.app"
PLUGINS="$HOME/Library/Application Support/JetBrains/IntelliJIdea2026.1/plugins"
python3 editors/jetbrains/build.py "$IDEA/Contents" "$PLUGINS"
```

Source builds omit release data by default. Open **Tools → PDXtra Status
and Settings** and set **Server path override** to the absolute path of
`target/debug/pdx-lsp`. The IDE stores this choice in the user profile.
**Apply and Restart** also retries a failed launch. The dialog shows the
server version, check mode, rule revision, overrides, available game version
and compatibility warnings. The IDE handles progress, cancellation and
diagnostics. On a missing rule revision in `pdx.toml`, use **Alt+Enter →
Download this rule revision** to approve the download. The server checks
the current pin again before installation and rechecks after success.

With Paradox Language Support, choose **Keep both** or **Turn off for plain
files**. Change that choice in the same dialog. The server still reads plain
sources for project analysis. The plugin applies the shared syntax grammar
only to unclaimed scripts. It keeps existing file associations and warns
if another plugin claims `.pdx`.

By default, the IDE uses its color scheme to highlight names, parameters
and localization keys in analyzed files, including YAML. To keep only
syntax colors, clear **Use semantic colors** in **Tools → PDXtra Status
and Settings** and select **Apply and Restart**.

Use **Alt+Enter** on a diagnostic to correct a field name, insert a
required field with a single known value, or add a missing UTF-8 byte-order
mark to a localization file. PDXtra edits the open document. Save it when
you are ready. If several values or targets are possible, choose one yourself.

Hover over a command to see its current scope. Choose **Navigate → PDXtra →
Show Current Scope Hints** to show or hide known scopes after opening braces.
Hints start off each time you open the project.

## Navigate a project

Use **Navigate → Symbol** to search the project by name. Results include
the game kind and source position. For example, search for `surveyed` to
distinguish country flags from planet flags.

Use **Refactor → Rename** on a project ID at its declaration or a use.
PDXtra checks all affected sources before offering the edit. Full checks
must be available. Enable plain files for a mixed project so the server
can check unsaved changes. A computed name or read-only use can prevent
the rename.

In the editor, use **Navigate → PDXtra** or right-click and choose **PDXtra**.
These actions use the current server session even when another plugin owns
the file.

- **Go to PDXtra Definition** opens the declaration or lists all matches.
- **Find PDXtra References** lists known uses in project sources.
- **PDXtra File Outline** lists declarations in the current file.

Type in a list to filter it. With plain files off, you can still reach
their saved declarations and uses from a `.pdx` file or project search.
PDXtra does not send their unsaved edits to the server. If the destination
has unsaved changes, navigation opens a read-only copy of the saved text
so the result still points to the correct line.

Definitions in Stellaris or a named mod open as read-only snapshots.
Use Find and Copy as in any editor tab. After changing a provider, reload
the project and follow the definition again to see the new source.

## Build with release data

Pass `--servers servers.json` to `build.py` to embed trusted release data.
Use [the lifecycle fixture](test/servers.py) as a format example. Set
`version` to the plugin version. Supply both `macos-arm64` and `windows-x64`.
Each entry needs the HTTPS `url` of the executable and its lowercase hex
`sha256`. The test fixture uses loopback HTTP. Include the hashes of earlier
compatible executables for that target in `compatible`, newest first.
Only those hashes qualify for fallback. All servers must also pass the
protocol check at startup.

Run the download tests for both targets with Java 21 or later. From the
repository root on macOS, use the IDE's JDK.

```sh
jdk="$IDEA/Contents/jbr/Contents/Home/bin"
tmp=$(mktemp -d)
"$jdk/javac" -d "$tmp" editors/jetbrains/src/ManagedServer.java editors/jetbrains/test/ManagedServerTest.java
"$jdk/java" -cp "$tmp" pdxtra.ManagedServerTest "$tmp"
```

## Verify in IDEA

Use the [attachment fixture](../../docs/augmented-pdxscript/jetbrains/README.md)
for the PLS 2.2.0 download and checksum. Set `pls` to that zip. Run from the
repository root in a graphical session. Leave the IDE alone to avoid autosave.

```sh
probe=docs/augmented-pdxscript/jetbrains/run.py
for layout in descriptor mixed; do
  PDXTRA_PLUGIN=features python3 -B "$probe" "$IDEA" "$layout" true
  for plain in true false; do
    PDXTRA_PLUGIN=1 python3 -B "$probe" "$IDEA" "$layout" "$plain"
    PDXTRA_PLUGIN=1 python3 -B "$probe" "$IDEA" "$layout" "$plain" "$pls"
  done
done
for plain in true false; do
  PDXTRA_PLUGIN=navigation python3 -B "$probe" "$IDEA" mixed "$plain"
  PDXTRA_PLUGIN=navigation python3 -B "$probe" "$IDEA" mixed "$plain" "$pls"
done
PDXTRA_PLUGIN=lifecycle python3 -B "$probe" "$IDEA" mixed true
python3 crates/pdx-lsp/tests/sessions.py
cargo test --locked -p pdx-lsp --test download
```

The `features` runs use the [same projects as VS Code](../../README.md#build-and-test-pdxtra).
They compare the plugin's definition targets, completion lists and automatic
scope hints with a separate run of the same server. The probe changes a
declaration, checks that the old target disappears, then uses IDEA's Undo.
It changes the scope and a localization key in memory and checks the new
hover text, hints and semantic tokens.

The fixture installs the production plugin in a temporary profile. It checks
editor tokens, ownership and the server's diagnostic versions across unsaved
edits and restores. The lifecycle case declines the download, simulates an
outage, starts a verified fallback and retries. It checks explicit paths,
protocol refusal, consent to switch, and recovery from a modified cache.
It also changes plain-file settings and checks that only one client remains. It runs with a different
plugin release, breaks and restores a registry marker, then requests the
missing-pin quick fix and installs a test revision from a loopback server.
The test checks the effective revision and the unchanged manifest.

The navigation case moves a technology declaration without saving and
compares project requests with a standalone server. It checks both flag
kinds, duplicate declarations, translation and sprite links, and competing
game and mod targets. It tests Find, Copy, highlighting, edit refusal and
Save in a game tab, then replaces the provider and opens a fresh snapshot.

## Protocol

The plugin requests `initializationOptions.projectFiles` and requires protocol
1 with `experimental.projectFiles`. The server sends `pdxtra/projectFiles`
with an absolute `paths` array whenever membership changes. Each snapshot
replaces the previous one. With plain files off, the plugin requests dynamic
definition registration to get every project destination. It limits document
sync to `.pdx` files and `pdx.toml`. IDEA 261 checks static definition support
and caches unsupported paths. It has no public
API to refresh open documents after selection changes. Retest the integration
in `Session.refreshDocuments` on IDE upgrades.

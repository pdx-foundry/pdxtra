# PDXtra for JetBrains

Use a JetBrains IDE with the built-in LSP client and TextMate Bundles enabled.
The minimum build is IntelliJ IDEA 2026.1.4 (IU-261.26222.65). Open the mod
root as a trusted project. The plugin looks for `pdx.toml`, `descriptor.mod`
or a `.pdx` source.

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

Open **Tools → PDXtra Status and Settings** and set the executable to the
absolute path of `target/debug/pdx-lsp`. The default is `pdx-lsp` on PATH.
The IDE stores this choice in the user profile.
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

## Verify in IDEA

Use the [attachment fixture](../../docs/augmented-pdxscript/jetbrains/README.md)
for the PLS 2.2.0 download and checksum. Set `pls` to that zip. Run from the
repository root in a graphical session. Leave the IDE alone to avoid autosave.

```sh
probe=docs/augmented-pdxscript/jetbrains/run.py
for layout in descriptor mixed; do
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

The fixture installs the production plugin in a temporary profile. It checks
editor tokens, ownership and the server's diagnostic versions across unsaved
edits and restores. The lifecycle case also changes plain-file settings,
tries a missing executable and an incompatible protocol, then restores the
server and checks that only one client remains. It runs with a different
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

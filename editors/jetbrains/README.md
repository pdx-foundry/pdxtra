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
sources for project analysis. The plugin only highlights unclaimed scripts,
leaves localization alone and never changes a file association. A competing
`.pdx` association produces a dismissible warning.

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

## Protocol

The plugin requests `initializationOptions.projectFiles` and requires protocol
1 with `experimental.projectFiles`. The server sends `pdxtra/projectFiles`
with an absolute `paths` array whenever membership changes. Each snapshot
replaces the previous one. The server uses the same selection as dynamic
document registrations. IDEA 261 caches unsupported paths and has no public
API to refresh open documents after selection changes. Retest the integration
in `Session.refreshDocuments` on IDE upgrades.

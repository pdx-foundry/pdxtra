# PDXtra for JetBrains

Use a JetBrains IDE with the built-in LSP client enabled.
The minimum build is IntelliJ IDEA 2026.1.4 (IU-261.26222.65). Open the mod
root as a trusted project. The plugin looks for `pdx.toml`, `descriptor.mod`
or a `.pdx` source.

## How editing works

IntelliJ parses each `.pdx` buffer into its native syntax tree (PSI). The
parser accepts incomplete code while you type. Brace and quote pairing,
indentation, line comments, folding and **Code → Reformat Code** work
without a server. Set tabs and indent size in **Settings → Editor →
Code Style → PDXtra**.

The compiler runs in `pdx-lsp`. It selects project files, interprets rules
and scopes, and supplies diagnostics, colors, completion edits, symbol
locations and safe renames. IntelliJ handles the popup, template stops,
navigation UI and edit history. The plugin uses the built-in LSP client
to keep unsaved buffers in sync with the compiler.

## Choose a language server

On Apple Silicon macOS and x64 Windows, a plugin built with release data
offers the matching `pdx-lsp` on first use and after an update. Choose
**Download** to install it or **Not now** to keep local editing only.
You do not need a standalone compiler. To try later, open **Tools → PDXtra
Status and Settings** and choose **Use matching pdx-lsp**.

The plugin checks the whole executable against its embedded SHA-256 hash
before installation and each launch. It keeps earlier downloads under
`pdxtra/servers` in the IDE configuration directory. If a download fails,
choose **Retry** or **Change server path**. The plugin can use a verified
compatible copy while offline. Local editing remains available without one.

A **Server path override** takes priority. If the server is incompatible,
correct the path or choose **Switch to managed pdx-lsp**. The plugin clears
the override only after it has the verified matching copy. It leaves your
executable, standalone tools and project pins in place.

## Run from source on macOS

Build with the target IDE's bundled JDK. The first build downloads the
TwelveMonkeys image readers from Maven Central into `target/jetbrains-deps`.
The build verifies [their checksums](imageio.sha256) and packages them with
the plugin. Build the matching compiler service from the same checkout.

```sh
git submodule update --init
cargo build --locked -p pdx-lsp -p pdx-cli
IDEA="/Applications/IntelliJ IDEA.app"
python3 -B editors/jetbrains/build.py "$IDEA/Contents" target/jetbrains --zip
```

In **Settings → Plugins**, open the gear menu and choose **Install Plugin
from Disk**. Select `target/jetbrains/pdxtra.zip` and restart the IDE.
For a development profile, you can also pass its plugins directory as
the second argument and omit `--zip` while that profile is closed.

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
sources for project analysis. PDXtra applies the plain script dialect only
to compiler-selected scripts opened as Plain Text. It leaves explicitly
overridden file types, YAML and other plugins' languages alone. It warns
if another plugin claims `.pdx`.

In a `.pdx` file, type `scripted_tr` and choose `scripted_trigger`, or
type `tech_a:` and choose `technology`. Use **Code → Code Completion →
Basic** to reopen the list. In a new declaration, Tab moves through
the placeholders. When editing an existing declaration, completing
the type leaves its body intact.

Type `{` to insert a pair and press Enter to open an indented line.
Press Enter after a nested closing brace to continue in the parent block.
The same block editing works in project scripts opened as Plain Text.
Files assigned to another language keep that language's typing behavior.

Open **Settings → Editor → Color Scheme → PDXtra** to preview and change
semantic colors. Each role inherits a style from the current scheme.
For example, you can change triggers independently of effects, or give
game ID declarations a different style from references. Localization keys
use the same setting in scripts and YAML.

To keep only syntax colors, clear **Use semantic colors** in **Tools →
PDXtra Status and Settings** and select **Apply and Restart**.

Hover over a sprite ID such as `picture = GFX_evt_ancient_tiyanki`, a
texture path, or an icon name to preview the image in Quick Documentation.
The caption shows the original dimensions and the game-relative path.
Previews preserve aspect ratio and fit within 480 × 240 pixels. A sprite
sheet shows the whole texture. The compiler follows parent sprites and
checks the mod for replacement textures before looking in dependencies
and Stellaris. If several dependencies supply the same asset, the preview
is omitted. Game images become available when the game finishes loading.

In a completion list, highlight a sprite, icon or texture to see its preview
beside the list. Try `picture = GFX_` and use the arrow keys to compare
images before inserting one. For automatic previews, enable the documentation
popup under **Settings → Editor → General → Code Completion**. You can
also invoke **Quick Documentation** on the selected suggestion.

Use **Alt+Enter** on a diagnostic to correct a field name, insert a
required field with a single known value, or add a missing UTF-8 byte-order
mark to a localization file. PDXtra edits the open document. Save it when
you are ready. If several values or targets are possible, choose one yourself.

Hover over a command to see its current scope. Choose **Navigate → PDXtra →
Show Current Scope Hints** to show or hide known scopes after opening braces.
Hints start off each time you open the project.

## Navigate a project

Hold **Command** on macOS or **Ctrl** on Windows while hovering over a
reference to see the link. Click to go to its definition. IntelliJ uses
the active keymap and the color scheme’s reference hyperlink style.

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
PDXTRA_PLUGIN=syntax python3 -B "$probe" "$IDEA" mixed true
PDXTRA_PLUGIN=completion python3 -B "$probe" "$IDEA" mixed true
PDXTRA_PLUGIN=highlight python3 -B "$probe" "$IDEA" mixed true
PDXTRA_PLUGIN=documentation python3 -B "$probe" "$IDEA" mixed true
PDXTRA_PLUGIN=completion-images python3 -B "$probe" "$IDEA" mixed true
for layout in descriptor mixed; do
  PDXTRA_PLUGIN=features python3 -B "$probe" "$IDEA" "$layout" true
  for plain in true false; do
    python3 -B "$probe" "$IDEA" "$layout" "$plain"
    python3 -B "$probe" "$IDEA" "$layout" "$plain" "$pls"
  done
done
for plain in true false; do
  PDXTRA_PLUGIN=navigation python3 -B "$probe" "$IDEA" mixed "$plain"
  PDXTRA_PLUGIN=navigation python3 -B "$probe" "$IDEA" mixed "$plain" "$pls"
done
PDXTRA_PLUGIN=restore python3 -B "$probe" "$IDEA" mixed true
PDXTRA_PLUGIN=lifecycle python3 -B "$probe" "$IDEA" mixed true
python3 crates/pdx-lsp/tests/sessions.py
cargo test --locked -p pdx-lsp --test download
```

The `syntax` run compares PSI nodes and UTF-16 ranges with the pinned
compiler parser. It formats valid files twice and checks compiler tokens
and structure again. Set `PDXTRA_SYNTAX_ROOT` to include extra `.pdx`
files. The test reformats copies in its temporary profile.

The `completion` run types into an editor, selects popup entries, follows
template stops, checks tabs and spaces, and preserves an existing body.

The `highlight` run types a comment above a declaration and samples the
colors IntelliJ paints between keystrokes. It also checks that a trigger
call changes color when its definition changes in another tab and that
new game definitions get colors without another keystroke.

The `documentation` run moves the mouse over a sprite reference and checks
the actual pixels and dimensions in the IDE's documentation popup.
The `completion-images` run checks that the popup changes between two
different textures and that only accepting a suggestion edits the file.
After building the plugin, check thumbnail sizing, transparency, cache
invalidation and damaged files separately with the IDE's JDK.

```sh
tmp=$(mktemp -d)
lib="target/jetbrains/pdxtra/lib/*"
"$jdk/javac" -proc:none -cp "$lib" -d "$tmp" editors/jetbrains/test/TexturePreviewsTest.java
"$jdk/java" -Djava.awt.headless=true -cp "$tmp:$lib" pdxtra.TexturePreviewsTest "$tmp"
```

The `features` runs use the [same projects as VS Code](../../README.md#build-and-test-pdxtra).
They compare the plugin's definition targets, completion lists and automatic
scope hints with a separate run of the same server. The probe changes a
declaration, checks that the old target disappears, then uses IDEA's Undo.
It changes the scope and a localization key in memory and checks the new
hover text, hints and semantic tokens. It checks native pairing, nested
indentation, Command-hover underlining and the destination of IntelliJ's
Go to Declaration action in both layouts.

The `restore` run starts IDEA with several open PDXtra tabs. It checks
that one server reports diagnostics for all of them before the probe
opens any files.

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
sync to `.pdx` files and `pdx.toml`.

The plugin requests `initializationOptions.referenceRanges`. When the server
advertises `experimental.referenceRanges`, [ReferenceRanges](src/ReferenceRanges.java)
caches the compiler's ranges for each file. This lets IntelliJ distinguish
`friend` in `event_target:friend` and `key` in `"Text $key$"`. Resolving a
reference still calls `textDocument/definition`. With an older protocol 1
server, use the explicit PDXtra navigation actions or update the server
to enable native references.

When both sides support `documentation`, the plugin requests
`pdxtra/documentation` with the same document and position as a standard
hover. The compiler returns a source range and ordered `parts`. Text parts
are escaped by the renderer. Image parts carry a local file URI and a
display path. [Documentation](src/Documentation.java) can render these
parts in sequence, with a caption for a standalone image. The plugin loads
thumbnails asynchronously. Older servers continue to use plain LSP hover.

For completion, the compiler attaches an opaque `data.pdxtraImage` key to
image suggestions. The selected row sends that key to
`pdxtra/completionDocumentation` and renders the same parts as hover.
This lets a short insertion name refer to a full sprite ID. IDEA 261
resolves LSP rows as symbols before consulting lookup element providers.
The symbol documentation provider uses the platform's internal
`LspCompletionObject` for this step. Run `completion-images` on IDE upgrades.

IDEA 261 moves cached semantic colors with the text while it asks for
new tokens. A server request for `workspace/semanticTokens/refresh` first
clears those colors in every open file. [Session](src/Session.java)
disables that request and asks IntelliJ to refresh on `pdxtra/status`
when loading the project can change definitions without an edit.

IDEA 261 caches unsupported file paths before project discovery finishes.
Its public client API cannot refresh the selected set of open documents.
Retest [ProjectDocuments](src/ProjectDocuments.java) on IDE upgrades. This
class isolates the use of the IDE's internal document synchronization API.

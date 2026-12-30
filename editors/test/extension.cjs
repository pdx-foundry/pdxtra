const assert = require("node:assert/strict");
const { mkdir, readFile, rm, writeFile } = require("node:fs/promises");
const { existsSync } = require("node:fs");
const { join } = require("node:path");
const { setTimeout: delay } = require("node:timers/promises");
const vscode = require("vscode");

async function until(condition, failure) {
  const deadline = Date.now() + 15000;
  while (!condition()) {
    if (Date.now() > deadline) assert.fail(failure());
    await delay(50);
  }
}

async function semanticTokens(document) {
  const request = name => vscode.commands.executeCommand(name, document.uri);
  const legend = await request("vscode.provideDocumentSemanticTokensLegend");
  const result = await request("vscode.provideDocumentSemanticTokens");
  if (!result) return [];
  const tokens = [];
  let line = 0, column = 0, end = 0;
  for (let i = 0; i < result.data.length; i += 5) {
    const [rows, delta, length, type, modifiers] = result.data.slice(i, i + 5);
    line += rows;
    column = rows ? delta : column + delta;
    assert.ok(rows || column >= end);
    end = column + length;
    const text = document.lineAt(line).text;
    assert.ok(length && end <= text.length);
    tokens.push([text.slice(column, end), legend.tokenTypes[type], modifiers]);
  }
  return tokens;
}

exports.run = async function () {
  const root = vscode.workspace.workspaceFolders[0].uri.fsPath;
  // VS Code can import a different STELLARIS_PATH from the login shell.
  const game = join(root, "..", "game");
  process.env.STELLARIS_PATH = game;
  process.env.PATH = process.env.PDX_TEST_NODE + ":" + process.env.PATH;
  const entry = vscode.Uri.file(join(root, "src/mod.pdx"));
  const manifest = vscode.Uri.file(join(root, "pdx.toml"));
  const extension = vscode.extensions.getExtension("pdx-foundry.pdxtra");
  await until(() => extension.isActive, () => "Extension did not activate at startup");
  const bar = extension.exports;
  const restart = () => vscode.commands.executeCommand("pdxtra.restartServer");
  const status = pattern => until(() => pattern.test(bar.text), () => `Expected ${pattern}, got ${bar.text}: ${bar.tooltip}`);
  const diagnostics = uri => vscode.languages.getDiagnostics(uri);
  const checkError = () => until(
    () => diagnostics(entry).some(d => d.code === "unknown-kind" && d.range.start.character === 12),
    () => JSON.stringify([bar.text, bar.tooltip, diagnostics(entry)]),
  );

  assert.ok(bar.text, "descriptor.mod must start analysis");
  const legacy = vscode.Uri.file(join(root, "events/legacy.txt"));
  const plain = await vscode.workspace.openTextDocument(legacy);
  await vscode.window.showTextDocument(plain);
  const open = path => vscode.workspace.openTextDocument(vscode.Uri.file(join(root, path)));
  const owned = await open("events/owned.txt");
  const credits = await open("credits.txt");
  const outside = await open("../outside.txt");

  await mkdir(join(game, "common/technology"), { recursive: true });
  await writeFile(join(game, "launcher-settings.json"), '{"version":"Test v4.6.2 (0abc)"}');
  await writeFile(join(game, "common/technology/test.txt"), "tech_space_science_1 = {}");
  await restart();
  await status(/Stellaris 4\.6\.2/);
  const typo = () => diagnostics(legacy).find(d => d.code === "unknown-reference");
  await until(typo, () => JSON.stringify(diagnostics(legacy)));
  const highlighted = document => until(() => document.languageId === "pdxscript",
    () => `Expected PDXScript for ${document.fileName}, got ${document.languageId}`);
  await highlighted(plain);
  // captureSyntaxTokens guesses by filename. Colorize uses the open model's language.
  await vscode.commands.executeCommand("_workbench.colorizeTextMateTokens", legacy);
  const asset = await open("interface/probe.gfx");
  async function definitions(document, name) {
    const offset = document.getText().lastIndexOf(name);
    assert.ok(offset >= 0);
    return vscode.commands.executeCommand("vscode.executeDefinitionProvider",
      document.uri, document.positionAt(offset + 1));
  }
  async function references(document, name) {
    const offset = document.getText().lastIndexOf(name);
    assert.ok(offset >= 0);
    return vscode.commands.executeCommand("vscode.executeReferenceProvider",
      document.uri, document.positionAt(offset + 1));
  }
  async function jump(document, name, target) {
    const results = await definitions(document, name);
    assert.equal(results.length, 1, JSON.stringify(results));
    assert.equal(results[0].uri.toString(), target.uri.toString());
    assert.equal(target.getText(results[0].range), name);
    assert.equal(target.offsetAt(results[0].range.start), target.getText().indexOf(name));
  }
  await highlighted(asset);
  await jump(asset, "GFX_base", asset);
  assert.deepEqual((await semanticTokens(asset)).filter(([name]) => name === "GFX_base"),
    [["GFX_base", "type", 1], ["GFX_base", "type", 0]]);
  assert.equal(owned.languageId, "stellaris");
  assert.equal(credits.languageId, "plaintext");
  assert.equal(outside.languageId, "plaintext");

  await vscode.languages.setTextDocumentLanguage(plain, "plaintext");
  assert.deepEqual(await semanticTokens(plain), []);
  assert.equal(plain.getText(typo().range), "tech_space_sciense_1");
  const suggestions = await vscode.commands.executeCommand("vscode.executeCompletionItemProvider",
    legacy, typo().range.start.translate(0, 5));
  const suggestion = suggestions.items.find(item => item.label === "tech_space_science_1");
  assert.equal(suggestion?.detail, "technology");
  assert.ok(suggestion.range.isEqual(typo().range));
  const fix = new vscode.WorkspaceEdit();
  fix.replace(legacy, suggestion.range, suggestion.insertText);
  assert.ok(await vscode.workspace.applyEdit(fix));
  await until(() => !typo(), () => JSON.stringify(diagnostics(legacy)));
  const [target] = await definitions(plain, "tech_space_science_1");
  assert.equal(target.uri.scheme, "pdxtra-source");
  // Peek releases its model before the selected result opens in a tab.
  await vscode.window.showTextDocument(plain);
  const cursor = plain.positionAt(plain.getText().indexOf("tech_space_science_1"));
  await vscode.commands.executeCommand("editor.action.peekLocations", plain.uri, cursor, [target], "peek");
  const preview = () => vscode.workspace.textDocuments.find(doc => doc.uri.toString() === target.uri.toString());
  await until(preview, () => "Missing Peek preview");
  await highlighted(preview());
  await vscode.commands.executeCommand("closeReferenceSearch");
  await until(() => !preview(), () => "Peek did not release the document");
  const view = await vscode.workspace.openTextDocument(target.uri);
  const editor = await vscode.window.showTextDocument(view, { preview: false });
  await highlighted(view);
  assert.equal(view.getText(target.range), "tech_space_science_1");
  await vscode.commands.executeCommand("editor.action.nextMatchFindAction");
  await until(() => editor.selection.isEqual(target.range), () => "Find did not select the technology ID");
  await vscode.commands.executeCommand("closeFindWidget");
  const clipboard = await vscode.env.clipboard.readText();
  try {
    await vscode.commands.executeCommand("editor.action.clipboardCopyAction");
    assert.equal(await vscode.env.clipboard.readText(), "tech_space_science_1");
  } finally {
    await vscode.env.clipboard.writeText(clipboard);
  }
  await vscode.commands.executeCommand("type", { text: "changed" });
  assert.equal(view.getText(), "tech_space_science_1 = {}");
  assert.equal(view.isDirty, false);
  assert.deepEqual(diagnostics(view.uri), []);
  assert.equal(await readFile(join(game, "common/technology/test.txt"), "utf8"), view.getText());
  await vscode.window.showTextDocument(plain);
  assert.ok(plain.isDirty);
  assert.equal(plain.languageId, "plaintext");
  assert.match(await readFile(legacy.fsPath, "utf8"), /tech_space_sciense_1/);
  await vscode.commands.executeCommand("workbench.action.files.revert");
  await until(typo, () => "Reverting the edit did not restore the diagnostic");

  const translation = vscode.Uri.file(join(root, "localisation/test_l_english.yml"));
  await mkdir(join(root, "localisation"), { recursive: true });
  await writeFile(translation.fsPath, '\ufeffl_english:\n key:0 "Text"\n');
  const localization = await vscode.workspace.openTextDocument(translation);
  const breakEntry = new vscode.WorkspaceEdit();
  breakEntry.delete(translation, new vscode.Range(1, 12, 1, 13));
  assert.ok(await vscode.workspace.applyEdit(breakEntry));
  assert.ok(localization.isDirty);
  assert.equal(localization.languageId, "yaml");
  await until(() => diagnostics(translation).some(d => d.code === "malformed-localization-entry"),
    () => "Missing localization error");
  assert.deepEqual(diagnostics(translation).map(d => d.code), ["malformed-localization-entry"]);

  const keep = process.env.PDX_TEST_CHOICE === "keep";
  const prompts = [];
  const original = vscode.window.showInformationMessage;
  vscode.window.showInformationMessage = async (message, ...choices) => {
    prompts.push([message, ...choices]);
    return choices[keep ? 0 : 1];
  };
  const cwtools = vscode.extensions.getExtension("tboby.cwtools-vscode");
  await cwtools.activate();
  const setting = () => vscode.workspace.getConfiguration("pdxtra").inspect("plainGameFiles").workspaceValue;
  await until(() => setting() === keep, () => JSON.stringify(prompts));
  if (!keep) {
    await until(() => !diagnostics(legacy).length && !diagnostics(translation).length,
      () => "Turning off plain game files did not clear their diagnostics");
  }
  await status(/Stellaris 4\.6\.2/);
  if (keep) await until(typo, () => "Keep Both lost plain diagnostics");
  assert.equal(plain.languageId, "plaintext");
  assert.ok(cwtools.isActive);
  assert.match(prompts[0][0], /CWTools/);
  assert.deepEqual(prompts[0].slice(1), ["Keep Both", "Turn Off PDXtra for Plain Game Files"]);
  await restart();
  await status(/Stellaris 4\.6\.2/);
  assert.equal(prompts.length, 1);
  assert.equal(setting(), keep);
  assert.equal(plain.languageId, "plaintext");
  assert.equal(owned.languageId, "stellaris");
  const another = await open("events/another.txt");
  if (!keep) {
    assert.equal(another.languageId, "plaintext");
    assert.equal(asset.languageId, "plaintext");
    assert.deepEqual(await semanticTokens(asset), []);
    assert.deepEqual(await definitions(asset, "GFX_base"), []);
    assert.deepEqual(await references(asset, "GFX_base"), []);
    await vscode.workspace.getConfiguration("pdxtra").update("plainGameFiles", true, vscode.ConfigurationTarget.Workspace);
  }
  await highlighted(another);
  await highlighted(asset);
  assert.equal(plain.languageId, "plaintext");
  vscode.window.showInformationMessage = original;

  await rm(game, { recursive: true });
  if (keep) return;
  await rm(join(root, "events"), { recursive: true });
  await writeFile(manifest.fsPath, "");
  await restart();
  await status(/Reduced: No Stellaris installation/);

  await rm(manifest.fsPath);
  await rm(join(root, "descriptor.mod"));
  await mkdir(join(root, "src"));
  await writeFile(entry.fsPath, "tech_probe: tecnology = { }\n");
  let document = await vscode.workspace.openTextDocument(entry);
  await vscode.window.showTextDocument(document);
  assert.equal(document.languageId, "pdxtra");
  await restart();
  await checkError();
  await status(/PDXtra \d+\.\d+\.\d+.*Reduced: No Stellaris installation/);

  const asText = await vscode.languages.setTextDocumentLanguage(document, "plaintext");
  const clear = new vscode.WorkspaceEdit();
  clear.delete(entry, asText.lineAt(0).range);
  assert.ok(await vscode.workspace.applyEdit(clear));
  await until(() => !diagnostics(entry).length, () => "Plain Text mode blocked .pdx sync");
  await vscode.commands.executeCommand("workbench.action.files.revert");
  document = await vscode.languages.setTextDocumentLanguage(asText, "pdxtra");
  await checkError();

  const moduleDir = join(root, "src/resonance");
  await mkdir(moduleDir);
  await mkdir(join(root, "events"));
  await writeFile(join(root, "src/resonance.pdx"), "module = events\nmodule = technologies");
  const technology = "tech_resonance: technology = {} probe: tecnology = {}";
  await writeFile(join(moduleDir, "technologies.pdx"), "\ufeff" + technology);
  const echo = await readFile(join(__dirname, "../../crates/pdx-lsp/tests/echo.pdx"), "utf8");
  await writeFile(join(root, "localisation/echo_l_english.yml"), '\ufeffl_english:\n title_key:0 "Échos 🌍"\n other:0 "🌍 $title_key$"\n');
  await writeFile(join(moduleDir, "events.pdx"),
    'country_event = { id = probe.2 title = "title_key" } # title_key\n' +
    "country_event = { id = probe.1 desc = \"🌍\" title = title_key immediate = { country_event = { id = legacy.1 } capital_scope = { owner = { } } } }\n" +
    "next: technology = { prerequisites = { tech_res } }\n" + echo);
  await writeFile(join(root, "events/colors.txt"), "country_event = { id = colors.1 title = title_key }");
  await writeFile(legacy.fsPath,
    "country_event = { id = legacy.1 desc = \"🌍\" title = title_key trigger = { has_technology = tech_resonance } immediate = { capital_scope = { owner = { } } } }");
  await writeFile(entry.fsPath, "tech_probe: tecnology = { }\nmodule = resonance\n");
  // Let the open buffer receive the module import before restarting the server.
  await until(() => document.getText().includes("module = resonance"), () => document.getText());
  await restart();
  await checkError();

  const caller = await open("src/resonance/events.pdx");
  const event = await open("events/legacy.txt");
  await until(() => event.getText().includes("tech_resonance"), () => event.getText());
  const [unopened] = await definitions(event, "tech_resonance");
  assert.equal(unopened.range.start.character, 0);
  const tech = await open("src/resonance/technologies.pdx");
  // Opening the target can invalidate an in-flight definition request. The
  // typo moves one column left when the server receives the BOM-free buffer.
  await until(() => diagnostics(tech.uri).some(d => d.code === "unknown-kind"
    && d.range.start.character === technology.indexOf("tecnology")),
    () => JSON.stringify(diagnostics(tech.uri)));
  await jump(event, "tech_resonance", tech);
  await jump(caller, "legacy.1", event);

  async function hover(document, name, expected) {
    const pos = document.positionAt(document.getText().lastIndexOf(name));
    const results = await vscode.commands.executeCommand("vscode.executeHoverProvider", document.uri, pos);
    const escaped = new vscode.MarkdownString().appendText(expected).value;
    assert.ok(results.some(h => h.range && document.getText(h.range) === name &&
      h.contents.some(part => part.value.includes(escaped))), JSON.stringify(results.map(h => h.contents.map(c => c.value))));
  }

  await hover(caller, "set_country_flag", "Current scope: country");
  for (const doc of [caller, event]) {
    const text = doc.getText();
    const before = diagnostics(doc.uri);
    const after = key => doc.positionAt(text.indexOf(key) + key.length);
    const range = new vscode.Range(after("capital_scope = {"), after("owner = { }"));
    const hints = async () => (await vscode.commands.executeCommand(
      "vscode.executeInlayHintProvider", doc.uri, range)).map(h => [h.position, h.label]);
    assert.deepEqual(await hints(), []);
    await vscode.commands.executeCommand("pdxtra.toggleScopeHints");
    assert.deepEqual(await hints(), [[range.start, "colony"], [after("owner = {"), "country"]]);
    await vscode.commands.executeCommand("pdxtra.toggleScopeHints");
    assert.deepEqual(await hints(), []);
    await hover(doc, "owner", "Current scope: colony");
    assert.equal(doc.getText(), text);
    assert.deepEqual(diagnostics(doc.uri), before);
  }
  const scriptEditor = await vscode.window.showTextDocument(caller);
  const contract = caller.lineAt(caller.positionAt(caller.getText().indexOf("from = system"))).range;
  await vscode.commands.executeCommand("pdxtra.toggleScopeHints");
  for (const scope of ["system", "country", "unknown"]) {
    if (scope !== "system") {
      await scriptEditor.edit(edit => edit.replace(caller.lineAt(contract.start.line).range,
        scope === "unknown" ? "" : "    from = country"));
    }
    const position = caller.positionAt(caller.getText().indexOf("save_event_target_as"));
    const hints = await vscode.commands.executeCommand(
      "vscode.executeInlayHintProvider", caller.uri, caller.lineAt(position).range);
    assert.deepEqual(hints.map(h => h.label), scope === "unknown" ? [] : [scope]);
    await hover(caller, "save_event_target_as", "Current scope: " + scope);
  }
  await vscode.commands.executeCommand("pdxtra.toggleScopeHints");
  await vscode.commands.executeCommand("undo");
  await vscode.commands.executeCommand("undo");
  assert.equal(caller.isDirty, false);

  const titles = await open("localisation/echo_l_english.yml");
  const titleEditor = await vscode.window.showTextDocument(titles);
  assert.equal(titles.lineAt(0).text, "l_english:");
  const roles = await semanticTokens(caller);
  assert.deepEqual(roles.filter(([name]) => name === "title_key"), [["title_key", "enumMember", 0]]);
  assert.deepEqual(roles.filter(([name]) => name === "echo_can_listen"),
    [["echo_can_listen", "function", 1], ["echo_can_listen", "function", 0]]);
  assert.ok(roles.some(([name, type]) => name === "FLAG" && type === "parameter"));
  const colors = await open("events/colors.txt");
  await highlighted(colors);
  assert.ok((await semanticTokens(colors)).some(([name, type]) => name === "title_key" && type === "enumMember"));
  const json = await vscode.languages.setTextDocumentLanguage(colors, "json");
  assert.deepEqual(await semanticTokens(json), []);
  assert.equal(json.languageId, "json");
  const titleRoles = async () => (await semanticTokens(titles)).filter(([name]) => name === "title_key");
  const expected = [["title_key", "enumMember", 1], ["title_key", "enumMember", 0]];
  assert.deepEqual(await titleRoles(), expected);
  await titleEditor.edit(edit => edit.replace(titles.lineAt(2).range, ' other:0 "🌍 title_key"'));
  assert.deepEqual(await titleRoles(), [expected[0]]);
  await vscode.commands.executeCommand("undo");
  assert.deepEqual(await titleRoles(), expected);
  await hover(event, "title_key", "Échos 🌍");
  await hover(caller, "title_key", "Échos 🌍");
  await titleEditor.edit(edit => edit.replace(titles.lineAt(1).range, ' title_key:0 "Unsaved"'));
  await hover(caller, "title_key", "Unsaved");
  await vscode.commands.executeCommand("undo");
  await hover(caller, "title_key", "Échos 🌍");

  for (const document of [tech, event]) {
    const uses = await references(document, "tech_resonance");
    assert.equal(uses.length, 2);
    for (const source of [tech, event]) {
      const use = uses.find(loc => loc.uri.toString() === source.uri.toString());
      assert.ok(use);
      assert.equal(source.getText(use.range), "tech_resonance");
    }
  }

  const outline = await vscode.commands.executeCommand("vscode.executeDocumentSymbolProvider", tech.uri);
  assert.deepEqual(outline.map(s => s.name), ["tech_resonance"]);
  assert.match(outline[0].detail, /technology/);
  assert.equal(tech.getText(outline[0].range), "tech_resonance: technology = {}");
  assert.equal(tech.getText(outline[0].selectionRange), "tech_resonance");
  for (const [name, source] of [["tech_resonance", tech], ["legacy.1", event]]) {
    const symbols = await vscode.commands.executeCommand("vscode.executeWorkspaceSymbolProvider", name);
    assert.deepEqual(symbols.map(s => s.name), [name]);
    assert.equal(symbols[0].location.uri.toString(), source.uri.toString());
    assert.equal(source.getText(symbols[0].location.range), name);
  }

  // Disabling sync must not turn project destinations into read-only views.
  const config = vscode.workspace.getConfiguration("pdxtra");
  await config.update("plainGameFiles", false, vscode.ConfigurationTarget.Workspace);
  await restart();
  await checkError();
  await jump(caller, "legacy.1", event);
  for (const name of ["is_inside_nebula", "save_event_target_as"]) {
    const position = caller.positionAt(caller.getText().indexOf(name));
    const { items } = await vscode.commands.executeCommand("vscode.executeCompletionItemProvider", caller.uri, position);
    const labels = items.map(item => item.label);
    assert.ok(labels.includes(name));
    assert.ok(!labels.includes("set_country_flag"));
    assert.ok(!labels.includes(name === "is_inside_nebula" ? "save_event_target_as" : "is_inside_nebula"));
  }
  const prerequisite = await vscode.commands.executeCommand("vscode.executeCompletionItemProvider",
    caller.uri, caller.positionAt(caller.getText().indexOf("tech_res") + "tech_res".length));
  const match = prerequisite.items.find(item => item.label === "tech_resonance");
  assert.equal(match?.detail, "technology");
  assert.equal(caller.getText(match.range), "tech_res");
  const accept = new vscode.WorkspaceEdit();
  accept.replace(caller.uri, match.range, match.insertText);
  assert.ok(await vscode.workspace.applyEdit(accept));
  await jump(caller, "tech_resonance", tech);
  await config.update("plainGameFiles", true, vscode.ConfigurationTarget.Workspace);

  await mkdir(game);
  await writeFile(join(game, "launcher-settings.json"), '{"version":"Test v4.6.2 (0abc)"}');
  await writeFile(manifest.fsPath, "");
  await restart();
  await status(/Stellaris 4\.6\.2/);
  assert.doesNotMatch(bar.text, /Reduced/);
  await checkError();

  const edit = new vscode.WorkspaceEdit();
  await vscode.workspace.openTextDocument(manifest);
  edit.insert(manifest, new vscode.Position(0, 0), "[rules");
  assert.ok(await vscode.workspace.applyEdit(edit));
  await until(() => diagnostics(manifest).length > 0, () => "Missing unsaved manifest error");

  async function selectServer(path) {
    await vscode.workspace.getConfiguration("pdxtra").update("serverPath", path, vscode.ConfigurationTarget.Global);
    await restart();
    assert.equal(document.languageId, "pdxtra");
    assert.deepEqual(await semanticTokens(caller), []);
    const tokens = await vscode.commands.executeCommand("_workbench.captureSyntaxTokens", entry);
    assert.ok(tokens.some(token => token.c === "tecnology" && token.t.includes("entity.name.type.pdxtra")));
    assert.match(bar.tooltip, /cargo build -p pdx-lsp/);
    assert.ok(bar.tooltip.includes(path));
    assert.equal(diagnostics(entry).length, 0);
  }

  await selectServer(join(root, "missing"));
  const fixture = join(__dirname, "server.cjs");
  process.env.PDX_TEST_SERVER = "wrong";
  await selectServer(fixture);
  assert.match(bar.tooltip, /0\.0\.7.*protocol 99.*requires protocol 1/);
  assert.ok(!existsSync(join(root, "initialized")));

  process.env.PDX_TEST_SERVER = "silent";
  await selectServer(fixture);
  assert.match(bar.tooltip, /Timed out/);

  // A protocol 1 server without root support still works with a manifest.
  process.env.PDX_TEST_SERVER = "old";
  await restart();
  await status(/sync~spin.*Loading Stellaris/);
  await rm(join(root, "initialized"));
  await rm(manifest.fsPath);
  await selectServer(fixture);
  assert.match(bar.tooltip, /workspace root support/);
  assert.ok(!existsSync(join(root, "initialized")));
  assert.ok(existsSync(join(root, "shutdown")));
  await writeFile(manifest.fsPath, "");
  delete process.env.PDX_TEST_SERVER;

  await vscode.workspace.getConfiguration("pdxtra").update("serverPath", undefined, vscode.ConfigurationTarget.Global);
  await restart();
  await status(/Reduced: Invalid project configuration/);
};

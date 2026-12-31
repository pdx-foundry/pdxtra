const assert = require("node:assert/strict");
const { readFile } = require("node:fs/promises");
const { join, relative, sep } = require("node:path");
const vscode = require("vscode");
const { semanticTokens, until } = require("./checks.cjs");

exports.run = async function () {
  const root = vscode.workspace.workspaceFolders[0].uri.fsPath;
  const mixed = process.env.PDX_LAYOUT === "mixed";
  const expected = JSON.parse(await readFile(join(root, "../expected.json"), "utf8"));
  const command = vscode.commands.executeCommand;
  process.env.STELLARIS_PATH = join(root, "../game");
  const bar = await vscode.extensions.getExtension("pdx-foundry.pdxtra").activate();
  if (bar.text.includes("Reduced: No Stellaris installation")) await command("pdxtra.restartServer");
  await until(() => bar.text.includes("Stellaris 4.6.2") && !bar.text.includes("Reduced"), () => bar.text);

  async function open(path) {
    const doc = await vscode.workspace.openTextDocument(join(root, path));
    await vscode.window.showTextDocument(doc, { preview: false });
    return doc;
  }
  const tech = await open(mixed ? "src/resonance/technologies.pdx" : "common/technology/technologies.txt");
  const event = await open("events/legacy.txt");
  const caller = await open(mixed ? "src/resonance/events.pdx" : "events/caller.txt");
  const gfx = await open("interface/probe.gfx");
  const loc = await open("localisation/test_l_english.yml");
  for (const doc of [tech, event, gfx, loc]) {
    const editor = await vscode.window.showTextDocument(doc);
    const original = doc.getText();
    const code = doc === loc ? "malformed-localization-entry" : "unclosed-at-eof";
    const error = () => vscode.languages.getDiagnostics(doc.uri).some(d => d.code === code);
    const end = original.trimEnd().length;
    assert.ok(await editor.edit(e => e.delete(new vscode.Range(doc.positionAt(end - 1), doc.positionAt(end)))));
    await until(error, () => "Missing " + code + " in " + doc.fileName);
    assert.ok(doc.isDirty);
    await command("undo");
    await until(() => !error(), () => "Stale " + code + " in " + doc.fileName);
    assert.equal(doc.getText(), original);
    assert.ok(!doc.isDirty);
  }

  const at = (doc, key) => {
    const offset = doc.getText().indexOf(key);
    assert.ok(offset >= 0, key);
    return doc.positionAt(offset);
  };
  const definitions = (doc, key) => command("vscode.executeDefinitionProvider", doc.uri, at(doc, key));
  const completions = async (doc, key) => {
    const { items } = await command("vscode.executeCompletionItemProvider", doc.uri, at(doc, key));
    return items.map(i => i.label).sort();
  };
  if (mixed) {
    const declarations = await open("src/mod.pdx");
    const header = await vscode.window.showTextDocument(declarations);
    const last = declarations.positionAt(declarations.getText().length);
    await header.edit(edit => edit.insert(last, "scripted_tr\ntech_a:"));
    for (const [line, prefix, label] of [
      [last.line, "scripted_tr", "scripted_trigger"],
      [last.line + 1, "tech_a:", "technology"],
    ]) {
      const position = new vscode.Position(line, prefix.length);
      const { items } = await command("vscode.executeCompletionItemProvider", declarations.uri, position);
      const item = items.find(i => i.label === label);
      assert.ok(item?.insertText instanceof vscode.SnippetString, label);
      assert.ok(item.insertText.value.includes("{\n\t$0\n}"), item.insertText.value);
    }
    await command("undo");
    assert.ok(!declarations.isDirty);
    assert.ok((await completions(tech, "technology")).includes("technology"));
  }
  const sample = await vscode.workspace.openTextDocument({
    language: mixed ? "pdxtra" : "pdxscript", content: "trigger = ",
  });
  const typing = await vscode.window.showTextDocument(sample);
  const end = sample.lineAt(0).range.end;
  typing.selection = new vscode.Selection(end, end);
  await command("type", { text: "{" });
  assert.equal(sample.getText(), "trigger = {}");
  await command("type", { text: "\n" });
  assert.match(sample.getText(), /^trigger = \{\r?\n[ \t]+\r?\n\}$/);
  assert.equal(typing.selection.active.line, 1);
  assert.ok(typing.selection.active.character > 0);
  await command("workbench.action.revertAndCloseActiveEditor");

  const answers = { "legacy/trigger": await completions(event, "has_technology") };
  for (const [source, key, target] of [[event, "tech_resonance", tech], [caller, "legacy.1", event]]) {
    const results = await definitions(source, key);
    assert.equal(results.length, 1, key);
    const [{ targetUri: uri, targetSelectionRange: range, originSelectionRange }] = results;
    assert.equal(source.getText(originSelectionRange), key);
    assert.equal(uri.toString(), target.uri.toString());
    answers[key] = [relative(root, uri.fsPath).split(sep).join("/"), range.start.line, range.start.character];
    assert.equal(target.getText(range), key);
    const references = await command("vscode.executeReferenceProvider", target.uri, range.start);
    assert.equal(references.length, 2);
    for (const doc of [source, target]) {
      const ref = references.find(r => r.uri.toString() === doc.uri.toString());
      assert.ok(ref && ref.range.start.isEqual(at(doc, key)), key);
      assert.equal(doc.getText(ref.range), key);
    }
    const symbols = await command("vscode.executeWorkspaceSymbolProvider", key);
    assert.ok(symbols.some(s => s.name === key && s.location.uri.toString() === target.uri.toString()));
    const outline = await command("vscode.executeDocumentSymbolProvider", target.uri);
    assert.ok(outline.some(s => s.name === key && s.selectionRange.isEqual(range)));
  }

  const editor = await vscode.window.showTextDocument(tech);
  await editor.edit(edit => edit.replace(new vscode.Range(0, 0, 0, "tech_resonance".length), "tech_changed"));
  assert.deepEqual(await definitions(event, "tech_resonance"), []);
  await command("undo");
  const restored = await definitions(event, "tech_resonance");
  assert.equal(restored.length, 1);
  assert.equal(restored[0].targetUri.toString(), tech.uri.toString());
  assert.equal(tech.getText(restored[0].targetSelectionRange), "tech_resonance");
  assert.ok(!tech.isDirty);

  async function hover(doc, key, expected) {
    const results = await command("vscode.executeHoverProvider", doc.uri, at(doc, key));
    const escaped = new vscode.MarkdownString().appendText(expected).value;
    assert.ok(results.some(h => h.contents.some(c => c.value.includes(escaped))), expected);
  }
  for (const doc of [event, caller]) await hover(doc, "title_key", "Échos 🌍");
  const script = await vscode.window.showTextDocument(caller);
  const range = () => new vscode.Range(new vscode.Position(0, 0), caller.positionAt(caller.getText().length));
  const hints = async () => (await command("vscode.executeInlayHintProvider", caller.uri, range())).map(h => h.label);
  assert.deepEqual(await hints(), []);
  await command("pdxtra.toggleScopeHints");
  for (const scope of ["colony", "country"]) {
    if (scope === "country") {
      const changed = await readFile(join(root, "../changed.txt"), "utf8");
      assert.ok(await script.edit(edit => edit.replace(range(), changed)));
    }
    await hover(caller, "owner", "Current scope: " + scope);
    answers[scope] = await hints();
    const tokens = await semanticTokens(caller);
    const title = scope === "country" ? "tech_resonance_desc" : "title_key";
    assert.ok(tokens.some(([name, type]) => name === title && type === "pdxLocalization"), title);
    const selector = scope === "country" ? ["root", "pdxScopeSlot"] : ["capital_scope", "pdxScopeLink"];
    assert.ok(tokens.some(([name, type]) => name === selector[0] && type === selector[1]), selector[0]);
    if (!mixed) continue;
    const current = scope === "country" ? "country" : "system";
    await hover(caller, "save_event_target_as", "Current scope: " + current);
    for (const key of ["save_event_target_as", "is_inside_nebula"]) {
      answers[current + "/" + key] = await completions(caller, key);
    }
  }
  await command("undo");
  assert.ok(!caller.isDirty);
  assert.deepEqual(answers, expected);
};

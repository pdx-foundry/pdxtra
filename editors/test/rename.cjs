const assert = require("node:assert/strict");
const { mkdir, readFile, writeFile } = require("node:fs/promises");
const { join } = require("node:path");
const { setTimeout: delay } = require("node:timers/promises");
const vscode = require("vscode");

exports.run = async function () {
  const root = vscode.workspace.workspaceFolders[0].uri.fsPath;
  process.env.STELLARIS_PATH = join(root, "..", "rename-game");
  const extension = vscode.extensions.getExtension("pdx-foundry.pdxtra");
  const bar = await extension.activate();
  // The extension may have started before the fixture set STELLARIS_PATH.
  if (bar.text.includes("Reduced: No Stellaris installation")) {
    await vscode.commands.executeCommand("pdxtra.restartServer");
  }
  const deadline = Date.now() + 15000;
  while (!bar.text.includes("Stellaris 4.6.2") || bar.text.includes("Reduced")) {
    if (Date.now() > deadline) assert.fail(bar.text);
    await delay(50);
  }

  const open = async name => {
    const document = await vscode.workspace.openTextDocument(join(root, name));
    await vscode.window.showTextDocument(document, { preview: false });
    return document;
  };
  const entry = await open("src/mod.pdx");
  const use = await open("events/use.txt");
  const original = [entry.getText(), use.getText()];
  const rename = document => vscode.commands.executeCommand("vscode.executeDocumentRenameProvider",
    document.uri, document.positionAt(document.getText().indexOf("surveyed") + 1), "explored");

  for (const document of [entry, use]) {
    const edit = await rename(document);
    assert.equal(edit.size, 2);
    for (const file of [entry, use]) {
      const [change] = edit.get(file.uri);
      assert.equal(file.getText(change.range), "surveyed");
      assert.equal(change.newText, "explored");
    }
  }
  assert.ok(await vscode.workspace.applyEdit(await rename(use)));
  assert.deepEqual([entry.getText(), use.getText()], original.map(text => text.replace("surveyed", "explored")));
  await vscode.commands.executeCommand("undo");
  assert.deepEqual([entry.getText(), use.getText()], original);

  const invalid = new vscode.WorkspaceEdit();
  invalid.insert(use.uri, new vscode.Position(0, 0), "inline_script = missing\n");
  assert.ok(await vscode.workspace.applyEdit(invalid));
  const before = [entry.getText(), use.getText()];
  await assert.rejects(rename(entry));
  assert.deepEqual([entry.getText(), use.getText()], before);
  assert.deepEqual(await Promise.all([entry, use].map(file => readFile(file.fileName, "utf8"))), original);
  await vscode.commands.executeCommand("undo");
  assert.deepEqual([entry.getText(), use.getText()], original);
  assert.equal((await rename(entry)).size, 2);

  async function quickFix(document, code) {
    const deadline = Date.now() + 15000;
    const diagnostic = () => vscode.languages.getDiagnostics(document.uri).find(d => d.code === code);
    let action;
    while (!action) {
      if (Date.now() > deadline) assert.fail(JSON.stringify(vscode.languages.getDiagnostics(document.uri)));
      await delay(100);
      if (!diagnostic()) continue;
      const actions = await vscode.commands.executeCommand("vscode.executeCodeActionProvider",
        document.uri, diagnostic().range, "quickfix");
      action = actions.find(item => item.command?.command === "pdxtra.applyFix");
    }
    await vscode.commands.executeCommand(action.command.command, ...action.command.arguments);
    while (diagnostic()) {
      if (Date.now() > deadline) assert.fail(code);
      await delay(50);
    }
    assert.ok(document.isDirty);
  }

  await mkdir(join(root, "common/technology"), { recursive: true });
  const tech = "tech_test = { arez = physics # keep\n tier = 1 category = { computing } }";
  await writeFile(join(root, "common/technology/test.txt"), tech);
  const script = await open("common/technology/test.txt");
  await quickFix(script, "unknown-field");
  assert.equal(script.getText(), tech.replace("arez", "area"));

  await mkdir(join(root, "localisation"));
  const name = "localisation/test_l_english.yml";
  const saved = 'l_english:\r\n key:0 "Échos 🌍"\r\n bad:0 "Missing\r\n';
  await writeFile(join(root, name), saved);
  const loc = await open(name);
  const translation = new vscode.WorkspaceEdit();
  translation.replace(loc.uri, new vscode.Range(1, 8, 1, 13), "Modifié");
  assert.ok(await vscode.workspace.applyEdit(translation));
  await quickFix(loc, "missing-localization-bom");
  assert.equal(await readFile(loc.fileName, "utf8"), saved);
  assert.ok(await loc.save());
  await vscode.commands.executeCommand("workbench.action.closeActiveEditor");
  const reopened = await open(name);
  const edited = saved.replace("Échos", "Modifié");
  assert.deepEqual(await readFile(loc.fileName), Buffer.from("\ufeff" + edited));
  assert.equal(reopened.getText().replace(/^\ufeff/, ""), edited);
  assert.equal(await readFile(script.fileName, "utf8"), tech);
};

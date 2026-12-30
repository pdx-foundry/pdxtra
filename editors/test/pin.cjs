const assert = require("node:assert/strict");
const { existsSync } = require("node:fs");
const { readFile, writeFile } = require("node:fs/promises");
const { join } = require("node:path");
const vscode = require("vscode");
const { quickFix, until, waitForAction } = require("./checks.cjs");

exports.run = async function () {
  const root = vscode.workspace.workspaceFolders[0].uri.fsPath;
  const run = join(root, "..");
  const pin = await readFile(join(run, "pin"), "utf8");
  const manifest = await readFile(join(root, "pdx.toml"), "utf8");
  // VS Code can import a different game path from the login shell.
  process.env.STELLARIS_PATH = join(run, "../rename-game");
  const bar = await vscode.extensions.getExtension("pdx-foundry.pdxtra").activate();
  const doc = await vscode.workspace.openTextDocument(join(root, "pdx.toml"));
  await vscode.window.showTextDocument(doc);
  const diagnostics = file => vscode.languages.getDiagnostics(file.uri);
  const missingPin = () => diagnostics(doc).find(d => d.code === "invalid-rules" && d.message.includes(pin));
  await until(missingPin, () => "Expected missing pin before restart");
  await vscode.commands.executeCommand("pdxtra.restartServer");
  const download = await waitForAction(doc, "pdxtra.downloadRules", missingPin);
  assert.deepEqual(download.arguments, [pin]);
  assert.ok(!existsSync(join(run, "rules", pin)));
  await writeFile(join(run, "approved"), "");
  await vscode.commands.executeCommand(download.command, pin);
  await until(() => !diagnostics(doc).length, () => JSON.stringify(diagnostics(doc)));
  await until(() => bar.text.includes("Stellaris 4.6.2") && !bar.text.includes("Reduced"), () => bar.text);
  assert.ok(existsSync(join(run, "rules", pin)));
  assert.ok(!existsSync(join(run, "unexpected")));
  assert.equal(await readFile(doc.fileName, "utf8"), manifest);

  for (const path of ["src/mod.pdx", "common/custom/test.txt"]) {
    const file = await vscode.workspace.openTextDocument(join(root, path));
    const editor = await vscode.window.showTextDocument(file, { preview: false });
    if (path.endsWith(".txt")) await until(() => file.languageId === "pdxscript", () => file.languageId);
    const original = file.getText();
    const draft = original.replace("enabled", "enablez").replace("choice", "choicz");
    const range = new vscode.Range(file.positionAt(0), file.positionAt(original.length));
    assert.ok(await editor.edit(edit => edit.replace(range, draft)));
    const ambiguous = () => diagnostics(file).find(d => d.code === "unknown-field" && file.getText(d.range) === "choicz");
    await until(ambiguous, () => JSON.stringify(diagnostics(file)));
    await quickFix(file, "unknown-field", "enablez", ambiguous().range);
    assert.equal(file.getText(), original.replace("choice", "choicz"));
    assert.equal(await readFile(file.fileName, "utf8"), original);
  }
};

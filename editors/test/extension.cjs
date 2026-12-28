const assert = require("node:assert/strict");
const { mkdir, rm, writeFile } = require("node:fs/promises");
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

exports.run = async function () {
  const root = vscode.workspace.workspaceFolders[0].uri.fsPath;
  // VS Code can import a different STELLARIS_PATH from the login shell.
  const game = join(root, "..", "game");
  process.env.STELLARIS_PATH = game;
  const entry = vscode.Uri.file(join(root, "src/mod.pdx"));
  const manifest = vscode.Uri.file(join(root, "pdx.toml"));
  const extension = vscode.extensions.getExtension("pdx-foundry.pdxtra");
  const bar = await extension.activate();
  const restart = () => vscode.commands.executeCommand("pdxtra.restartServer");
  const status = pattern => until(() => pattern.test(bar.text), () => `Expected ${pattern}, got ${bar.text}: ${bar.tooltip}`);
  const diagnostics = uri => vscode.languages.getDiagnostics(uri);
  const checkError = () => until(
    () => diagnostics(entry).some(d => d.code === "unknown-kind" && d.range.start.character === 12),
    () => JSON.stringify([bar.text, bar.tooltip, diagnostics(entry)]),
  );

  assert.ok(!bar.text, "descriptor.mod alone must not start analysis");
  await writeFile(manifest.fsPath, "");
  await restart();
  await status(/Reduced: No Stellaris installation/);

  await rm(manifest.fsPath);
  await rm(join(root, "descriptor.mod"));
  await mkdir(join(root, "src"));
  await writeFile(entry.fsPath, "tech_probe: tecnology = { }\n");
  const document = await vscode.workspace.openTextDocument(entry);
  await vscode.window.showTextDocument(document);
  assert.equal(document.languageId, "pdxtra");
  await restart();
  await checkError();
  await status(/PDXtra \d+\.\d+\.\d+.*Reduced: No Stellaris installation/);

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
    const tokens = await vscode.commands.executeCommand("_workbench.captureSyntaxTokens", entry);
    assert.ok(tokens.some(token => token.c === "tecnology" && token.t.includes("entity.name.type.pdxtra")));
    assert.match(bar.tooltip, /cargo build -p pdx-lsp/);
    assert.ok(bar.tooltip.includes(path));
    assert.equal(diagnostics(entry).length, 0);
  }

  await selectServer(join(root, "missing"));
  await selectServer(join(__dirname, "incompatible.cjs"));
  assert.match(bar.tooltip, /0\.0\.7.*protocol 99.*requires protocol 1/);
  assert.ok(existsSync(join(root, "shutdown")));

  await vscode.workspace.getConfiguration("pdxtra").update("serverPath", undefined, vscode.ConfigurationTarget.Global);
  await restart();
  await status(/Reduced: Invalid project configuration/);
};

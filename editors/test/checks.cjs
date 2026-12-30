const assert = require("node:assert/strict");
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

async function waitForAction(document, command, diagnostic, through) {
  const deadline = Date.now() + 15000;
  let action;
  while (!action) {
    if (Date.now() > deadline) assert.fail(JSON.stringify(vscode.languages.getDiagnostics(document.uri)));
    await delay(100);
    if (!diagnostic()) continue;
    const range = diagnostic().range;
    let actions;
    try {
      actions = await vscode.commands.executeCommand("vscode.executeCodeActionProvider",
        document.uri, through ? range.union(through) : range, "quickfix");
    } catch (error) {
      // VS Code can cancel a lookup as diagnostics refresh. Never retry an edit.
      if (error.name === "Canceled") continue;
      throw error;
    }
    const fixes = actions.filter(item => item.command?.command === command);
    if (through && fixes.length) assert.equal(fixes.length, 1, "Ambiguous field also got a fix");
    action = fixes[0];
  }
  return action.command;
}

async function quickFix(document, code, field, through) {
  const diagnostic = () => vscode.languages.getDiagnostics(document.uri).find(d => d.code === code &&
    (!field || document.getText(d.range) === field));
  const action = await waitForAction(document, "pdxtra.applyFix", diagnostic, through);
  const applied = await vscode.commands.executeCommand(action.command, ...action.arguments);
  assert.ok(applied, "Failed to apply fix to " + document.fileName);
  await until(() => !diagnostic(), () => code);
  assert.ok(document.isDirty);
}

exports.waitForAction = waitForAction;
exports.quickFix = quickFix;
exports.semanticTokens = semanticTokens;
exports.until = until;

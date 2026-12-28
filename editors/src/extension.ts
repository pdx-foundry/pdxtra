import { access, constants } from "node:fs/promises";
import { isAbsolute } from "node:path";
import * as vscode from "vscode";
import { LanguageClient, State, TransportKind } from "vscode-languageclient/node";

const protocolVersion = 1;
const restartCommand = "pdxtra.restartServer";
const install = "Build pdx-lsp with cargo build -p pdx-lsp, set pdxtra.serverPath to its absolute path and run PDXtra: Restart Language Server.";

interface ProjectStatus {
  reduced: boolean;
  reason: string;
  gameVersion?: string | null;
}

function statusText(version: string, status: ProjectStatus | undefined, progress: string[]) {
  const parts = [`PDXtra ${version}`];
  if (status?.gameVersion) parts.push(`Stellaris ${status.gameVersion}`);
  if (status?.reduced) parts.push(`Reduced: ${status.reason.split(". ")[0]}`);
  if (progress.length) parts.push(`$(sync~spin) ${progress.join(", ")}`);

  return parts.join(" · ");
}

async function projectFolder() {
  for (const folder of vscode.workspace.workspaceFolders ?? []) {
    if (folder.uri.scheme !== "file") continue;

    const pattern = new vscode.RelativePattern(folder, "{pdx.toml,**/*.pdx}");
    if ((await vscode.workspace.findFiles(pattern, null, 1)).length) return folder;
  }
}

function showFailure(bar: vscode.StatusBarItem, message: string) {
  bar.text = "$(warning) PDXtra";
  bar.tooltip = message;
  void vscode.window.showErrorMessage(message, "Open Settings").then(choice => {
    if (choice) return vscode.commands.executeCommand("workbench.action.openSettings", "pdxtra.serverPath");
  });
}

async function stop(client: LanguageClient) {
  try {
    await client.dispose();
  } catch (error) {
    // LanguageClient terminates the process after a shutdown timeout.
    client.outputChannel.appendLine(`pdx-lsp did not shut down cleanly: ${error}`);
  }
}

async function start(
  context: vscode.ExtensionContext,
  bar: vscode.StatusBarItem,
  outputChannel: vscode.OutputChannel,
) {
  const folder = await projectFolder();
  if (!folder) return;

  bar.text = "$(sync~spin) PDXtra starting";
  bar.tooltip = undefined;
  bar.show();

  const configured = vscode.workspace.getConfiguration("pdxtra").get<string>("serverPath");
  const executable = process.platform === "win32" ? "pdx-lsp.exe" : "pdx-lsp";
  const path = configured || context.asAbsolutePath(`bin/${executable}`);

  try {
    if (!isAbsolute(path)) throw new Error("Expected an absolute path");
    await access(path, constants.X_OK);
  } catch {
    showFailure(bar, `Cannot run pdx-lsp at ${path}. ${install}`);
    return;
  }

  let status: ProjectStatus | undefined;
  const progress = new Map<string | number, string>();

  function render() {
    const version = client.initializeResult?.serverInfo?.version ?? "unknown";
    bar.text = statusText(version, status, [...progress.values()]);
    bar.tooltip = [path, status?.reason].filter(Boolean).join("\n");
  }

  const manifest = vscode.Uri.joinPath(folder.uri, "pdx.toml").toString();

  function shouldSync(document: vscode.TextDocument): boolean {
    // LanguageClient opens existing documents before start() returns.
    if (!compatible()) return false;
    if (document.uri.toString() === manifest) return true;

    return document.uri.path.endsWith(".pdx") && vscode.workspace.getWorkspaceFolder(document.uri) === folder;
  }

  const client = new LanguageClient("pdxtra", "PDXtra", {
    command: path,
    transport: TransportKind.stdio,
  }, {
    outputChannel,
    workspaceFolder: folder,
    initializationOptions: { workspaceIsProjectRoot: true },
    documentSelector: [
      { scheme: "file", language: "pdxtra", pattern: "**/*.pdx" },
      { scheme: "file", pattern: "**/pdx.toml" },
    ],
    connectionOptions: { maxRestartCount: 0 },
    middleware: {
      async didOpen(document, next) {
        if (shouldSync(document)) await next(document);
      },
      async didChange(event, next) {
        if (shouldSync(event.document)) await next(event);
      },
      async didClose(document, next) {
        if (shouldSync(document)) await next(document);
      },
      handleDiagnostics(uri, diagnostics, next) {
        if (compatible()) next(uri, diagnostics);
      },
      handleWorkDoneProgress(token, value, next) {
        if (!compatible()) return;
        if (value.kind === "end") progress.delete(token);
        else if (value.message) progress.set(token, value.message);
        else if (value.kind === "begin") progress.set(token, value.title);

        render();
        next(token, value);
      },
    },
  });

  function compatible(): boolean {
    return client.initializeResult?.capabilities.experimental?.pdxtraProtocolVersion === protocolVersion;
  }

  client.onNotification("pdxtra/status", (update: ProjectStatus) => {
    if (!compatible()) return;
    status = update;
    render();
  });

  try {
    await client.start();
  } catch (error) {
    showFailure(bar, `Cannot start pdx-lsp at ${path}. ${error}. ${install}`);
    return;
  }

  if (!compatible()) {
    const version = client.initializeResult?.serverInfo?.version ?? "unknown";
    const actual = client.initializeResult?.capabilities.experimental?.pdxtraProtocolVersion ?? "unknown";
    await stop(client);
    showFailure(bar, `Incompatible pdx-lsp ${version} at ${path} (protocol ${actual}). PDXtra requires protocol ${protocolVersion}. ${install}`);
    return;
  }

  client.onDidChangeState(({ newState }) => {
    if (newState === State.Stopped) bar.text = "$(warning) PDXtra stopped";
  });
  render();
  return client;
}

let running: Promise<LanguageClient | undefined> = Promise.resolve(undefined);

/** Start analysis for the first PDXtra folder and serialize restart requests. */
export async function activate(context: vscode.ExtensionContext) {
  const output = vscode.window.createOutputChannel("PDXtra");
  const bar = vscode.window.createStatusBarItem(vscode.StatusBarAlignment.Left);
  bar.name = "PDXtra";
  bar.command = restartCommand;

  async function restart() {
    running = running.then(async client => {
      if (client) await stop(client);
      bar.hide();
      bar.text = "";
      return start(context, bar, output);
    }).catch(error => {
      showFailure(bar, `Could not start PDXtra. ${error}`);
      return undefined;
    });
    await running;
  }

  context.subscriptions.push(output, bar, vscode.commands.registerCommand(restartCommand, restart));
  await restart();
  return bar;
}

/** Let the server finish shutdown before the extension host exits. */
export async function deactivate() {
  const client = await running;
  if (client) await stop(client);
}

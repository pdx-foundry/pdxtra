import { createHash } from "node:crypto";
import { spawn } from "node:child_process";
import { once } from "node:events";
import { isAbsolute, relative, sep } from "node:path";
import * as vscode from "vscode";
import { CancellationToken, InitializeResult, LanguageClient, Message, State } from "vscode-languageclient/node";

const protocolVersion = 1;
const scriptLanguage = "pdxscript";
const languageChoice = new WeakMap<vscode.TextDocument, "automatic" | "manual">();
let showScopeHints = false;
const restartCommand = "pdxtra.restartServer";
const install = "Build pdx-lsp with cargo build -p pdx-lsp, set pdxtra.serverPath to its absolute path and run PDXtra: Restart Language Server.";

class PdxLanguageClient extends LanguageClient {
  // Startup failures have one actionable notification with the selected path.
  override error(message: string, data?: unknown, notify: boolean | "force" = true) {
    super.error(message, data, this.state === State.Running && notify);
  }
}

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

function incompatibility(result: InitializeResult, needsRootSupport: boolean) {
  const capabilities = result.capabilities?.experimental;
  const protocol = capabilities?.pdxtraProtocolVersion;
  if (protocol !== protocolVersion) {
    return `Server protocol ${protocol ?? "unknown"}. PDXtra requires protocol ${protocolVersion}.`;
  }

  if (needsRootSupport && capabilities.workspaceIsProjectRoot !== true) {
    return `PDXtra requires protocol ${protocolVersion} and workspace root support for projects without pdx.toml or descriptor.mod.`;
  }
}

async function projectFolder() {
  for (const folder of vscode.workspace.workspaceFolders ?? []) {
    if (folder.uri.scheme !== "file") continue;

    const hasFile = async (glob: string) => {
      const pattern = new vscode.RelativePattern(folder, glob);
      return (await vscode.workspace.findFiles(pattern, null, 1)).length > 0;
    };

    if (await hasFile("pdx.toml") || await hasFile("descriptor.mod")) {
      return { folder, needsRootSupport: false };
    }

    if (await hasFile("**/*.pdx")) return { folder, needsRootSupport: true };
  }
}

function showFailure(bar: vscode.StatusBarItem, message: string) {
  bar.text = "$(warning) PDXtra";
  bar.tooltip = message;
  void vscode.window.showErrorMessage(message, "Open Settings").then(choice => {
    if (choice) return vscode.commands.executeCommand("workbench.action.openSettings", "pdxtra.serverPath");
  });
}

async function highlightScript(document: vscode.TextDocument) {
  if (document.isClosed || document.languageId !== "plaintext" || languageChoice.has(document)) return;
  if (!/\.(txt|gfx|asset|gui)$/i.test(document.uri.path)) return;

  const script = await vscode.languages.setTextDocumentLanguage(document, scriptLanguage);
  languageChoice.set(script, "automatic");
}

async function restorePlainText(output: vscode.LogOutputChannel) {
  for (const document of vscode.workspace.textDocuments) {
    if (document.isClosed || languageChoice.get(document) !== "automatic" || document.languageId !== scriptLanguage) continue;

    try {
      await vscode.languages.setTextDocumentLanguage(document, "plaintext");
      languageChoice.delete(document);
    } catch (error) {
      output.warn(`Could not restore Plain Text for ${document.fileName}: ${error}`);
    }
  }
}

const sourceScheme = "pdxtra-source";
// Peek closes its document before opening the selected URI in a tab.
// Keep the latest snapshot per file across closes until the server restarts.
const snapshots = new Map<string, { revision: string; text: string }>();

function definitionLink(target: vscode.Location | vscode.LocationLink): vscode.LocationLink {
  if ("targetUri" in target) return target;
  return { targetUri: target.uri, targetRange: target.range, targetSelectionRange: target.range };
}

async function snapshot(location: vscode.LocationLink) {
  const bytes = await vscode.workspace.fs.readFile(location.targetUri);
  const query = createHash("sha256").update(bytes).digest("hex");
  const uri = location.targetUri.with({ scheme: sourceScheme, query });
  const text = new TextDecoder("utf-8", { fatal: true }).decode(bytes);
  snapshots.set(uri.fsPath, { revision: query, text });
  return { ...location, targetUri: uri };
}

async function start(
  context: vscode.ExtensionContext,
  bar: vscode.StatusBarItem,
  outputChannel: vscode.LogOutputChannel,
) {
  const project = await projectFolder();
  if (!project) return;

  const { folder, needsRootSupport } = project;

  bar.text = "$(sync~spin) PDXtra starting";
  bar.tooltip = undefined;
  bar.show();

  const settings = vscode.workspace.getConfiguration("pdxtra");
  const configured = settings.get<string>("serverPath");
  const plainGameFiles = settings.get<boolean>("plainGameFiles", true);
  if (!plainGameFiles) await restorePlainText(outputChannel);

  const executable = process.platform === "win32" ? "pdx-lsp.exe" : "pdx-lsp";
  const path = configured || context.asAbsolutePath(`bin/${executable}`);

  if (!isAbsolute(path)) {
    showFailure(bar, `Expected an absolute path to pdx-lsp, got ${path}. ${install}`);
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

  let projectFiles = new Set<string>();

  function shouldSync(document: vscode.TextDocument): boolean {
    if (document.uri.scheme !== "file") return false;
    if (document.uri.toString() === manifest) return true;

    if (document.uri.path.endsWith("/pdx.toml")) return false;

    const file = relative(folder.uri.fsPath, document.uri.fsPath);
    return !isAbsolute(file) && file !== ".." && !file.startsWith(`..${sep}`);
  }

  const child = spawn(path, [], { cwd: folder.uri.fsPath });
  try {
    await once(child, "spawn");
  } catch (error) {
    showFailure(bar, `Cannot run pdx-lsp at ${path}. ${error}. ${install}`);
    return;
  }

  let failure: string | undefined;
  let cwtools: vscode.Disposable | undefined;
  const client = new PdxLanguageClient("pdxtra", "PDXtra", async () => child, {
    outputChannel,
    initializationFailedHandler: () => false,
    workspaceFolder: folder,
    initializationOptions: { workspaceIsProjectRoot: true, projectFiles: true, plainGameFiles, hidesByteOrderMark: true },
    documentSelector: [
      { scheme: "file", pattern: "**/*.pdx" },
      { scheme: "file", pattern: "**/pdx.toml" },
    ],
    connectionOptions: {
      maxRestartCount: 0,
      messageStrategy: {
        handleMessage(message, next) {
          // initialize is the only outstanding request during startup. Check its
          // reply before LanguageClient sends initialized or opens documents.
          if (client.state === State.Starting && Message.isResponse(message) && message.result) {
            const result = message.result as InitializeResult;
            const reason = incompatibility(result, needsRootSupport);
            if (reason) {
              failure = `Incompatible pdx-lsp ${result.serverInfo?.version ?? "unknown"} at ${path}. ${reason}`;
              child.kill("SIGKILL");
              return;
            }
          }

          next(message);
        },
      },
    },
    middleware: {
      async provideInlayHints(document, range, token, next) {
        if (!showScopeHints) return [];
        const hints = await next(document, range, token);
        return showScopeHints ? hints : [];
      },
      provideDocumentSemanticTokens(document, token, next) {
        const language = document.languageId;
        const localization = language === "yaml" && document.uri.path.endsWith(".yml");
        if (!localization && !["pdxtra", scriptLanguage, "stellaris"].includes(language)) return null;
        return next(document, token);
      },
      async provideDefinition(document, position, token, next) {
        const result = await next(document, position, token);
        if (!client.initializeResult?.capabilities.experimental?.projectFiles) return result;
        if (!Array.isArray(result) || !result.length) return result;
        const locations = result.map(definitionLink);
        const external = locations.filter(loc => !projectFiles.has(loc.targetUri.fsPath));
        if (!external.length) return locations;

        // Read into memory before rechecking the ranges. A provider may have
        // changed between the original request and the client reading its file.
        const views = new Map<vscode.LocationLink, vscode.LocationLink>();
        for (const loc of external) {
          if (token.isCancellationRequested) return;
          try {
            views.set(loc, await snapshot(loc));
          } catch (error) {
            outputChannel.warn(`Cannot open definition at ${loc.targetUri}: ${error}`);
          }
        }
        const current = await next(document, position, token);
        if (!Array.isArray(current)) return;
        const verified = current.map(definitionLink);
        return locations.flatMap(loc => {
          if (!verified.some(item => item.targetUri.toString() === loc.targetUri.toString()
            && item.targetRange.isEqual(loc.targetRange)
            && item.targetSelectionRange?.isEqual(loc.targetSelectionRange ?? loc.targetRange))) return [];
          if (projectFiles.has(loc.targetUri.fsPath)) return [loc];
          const view = views.get(loc);
          return view ? [view] : [];
        });
      },
      async handleRegisterCapability(params, next) {
        await next(params, CancellationToken.None);
        // Older servers only register file watches and check augmented sources.
        if (plainGameFiles && params.registrations.some(r => r.method === "textDocument/didOpen")) {
          cwtools ??= watchCWTools(context);
        }
      },
      async didOpen(document, next) {
        if (!shouldSync(document)) return;

        await next(document);
        // The server's didOpen selectors restrict plain scripts to project files.
        if (plainGameFiles) await highlightScript(document);
      },
      async didChange(event, next) {
        if (shouldSync(event.document)) await next(event);
      },
      async didClose(document, next) {
        if (shouldSync(document)) await next(document);
      },
      handleWorkDoneProgress(token, value, next) {
        if (value.kind === "end") progress.delete(token);
        else if (value.message) progress.set(token, value.message);
        else if (value.kind === "begin") progress.set(token, value.title);

        render();
        next(token, value);
      },
    },
  });

  // The language client advertises only standard types by default.
  client.registerFeature({
    fillClientCapabilities(capabilities) {
      const types: { id: string }[] = context.extension.packageJSON.contributes.semanticTokenTypes;
      capabilities.textDocument?.semanticTokens?.tokenTypes.push(...types.map(type => type.id));
    },
    initialize() {},
    getState: () => ({ kind: "static" }),
    clear() {},
  });

  client.onNotification("pdxtra/projectFiles", ({ paths }: { paths: string[] }) => {
    projectFiles = new Set(paths.map(path => vscode.Uri.file(path).fsPath));
  });

  client.onNotification("pdxtra/status", (update: ProjectStatus) => {
    status = update;
    render();
  });

  const timeout = setTimeout(() => {
    failure = `Timed out starting pdx-lsp at ${path}.`;
    child.kill("SIGKILL");
  }, 10_000);

  try {
    await client.start();
  } catch (error) {
    failure ??= `Cannot start pdx-lsp at ${path}. ${error}.`;
    child.kill("SIGKILL");
  } finally {
    clearTimeout(timeout);
  }

  if (failure) {
    showFailure(bar, `${failure} ${install}`);
    return;
  }

  const toggleHints = vscode.commands.registerCommand("pdxtra.toggleScopeHints", () => {
    showScopeHints = !showScopeHints;
    const feature = client.getFeature("textDocument/inlayHint");
    for (const document of vscode.workspace.textDocuments) {
      feature.getProvider(document)?.onDidChangeInlayHints.fire();
    }
  });

  client.onDidChangeState(({ newState }) => {
    if (newState === State.Stopped) {
      cwtools?.dispose();
      bar.text = "$(warning) PDXtra stopped";
    }
  });
  render();
  return async () => {
    toggleHints.dispose();
    cwtools?.dispose();
    try {
      await client.dispose();
    } catch (error) {
      outputChannel.appendLine(`pdx-lsp did not shut down cleanly: ${error}`);
      child.kill("SIGKILL");
    }
  };
}

function watchCWTools(context: vscode.ExtensionContext) {
  let timer: NodeJS.Timeout | undefined;
  let asked = context.workspaceState.get("askedAboutCWTools", false);

  async function check() {
    clearTimeout(timer);
    const settings = vscode.workspace.getConfiguration("pdxtra");
    if (asked || settings.inspect("plainGameFiles")?.workspaceValue !== undefined ||
        !settings.get("plainGameFiles")) return;

    const cwtools = vscode.extensions.getExtension("tboby.cwtools-vscode");
    if (!cwtools) return;

    // VS Code reports installation changes, but has no extension activation event.
    if (!cwtools.isActive) {
      timer = setTimeout(check, 1000);
      return;
    }

    asked = true;
    await context.workspaceState.update("askedAboutCWTools", true);
    const keep = "Keep Both";
    const disable = "Turn Off PDXtra for Plain Game Files";
    const choice = await vscode.window.showInformationMessage(
      "CWTools and PDXtra both check plain game files. You may see two sets of messages.",
      keep, disable,
    );

    if (choice) {
      await settings.update("plainGameFiles", choice === keep, vscode.ConfigurationTarget.Workspace);
    }
  }

  const listener = vscode.extensions.onDidChange(check);
  void check();
  return vscode.Disposable.from(listener, { dispose: () => clearTimeout(timer) });
}

let running: Promise<(() => Promise<void>) | undefined> = Promise.resolve(undefined);

/** Start analysis for the first PDXtra folder and serialize restart requests. */
export async function activate(context: vscode.ExtensionContext) {
  context.subscriptions.push(vscode.workspace.registerTextDocumentContentProvider(sourceScheme, {
    provideTextDocumentContent(uri) {
      const snapshot = snapshots.get(uri.fsPath);
      return snapshot?.revision === uri.query ? snapshot.text : undefined;
    },
  }), vscode.workspace.onDidOpenTextDocument(document => {
    if (document.uri.scheme === sourceScheme) void highlightScript(document);
  }));
  const output = vscode.window.createOutputChannel("PDXtra", { log: true });
  const bar = vscode.window.createStatusBarItem(vscode.StatusBarAlignment.Left);
  bar.name = "PDXtra";
  bar.command = restartCommand;

  async function restart() {
    running = running.then(async stop => {
      await stop?.();
      snapshots.clear();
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
  // A language change closes and reopens the same document. A real reopen
  // creates a new document, so a manual choice lasts for this buffer only.
  context.subscriptions.push(vscode.workspace.onDidCloseTextDocument(document => {
    languageChoice.set(document, "manual");
  }));
  context.subscriptions.push(vscode.workspace.onDidChangeConfiguration(event => {
    if (event.affectsConfiguration("pdxtra.plainGameFiles")) void restart();
  }));
  await restart();
  return bar;
}

/** Let the server finish shutdown before the extension host exits. */
export async function deactivate() {
  const stop = await running;
  await stop?.();
}

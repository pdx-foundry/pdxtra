#!/usr/bin/env node
const { createMessageConnection } = require("vscode-jsonrpc/node");
const { writeFileSync } = require("node:fs");

const connection = createMessageConnection(process.stdin, process.stdout);
connection.onRequest("initialize", () => ({
  serverInfo: { name: "pdx-lsp", version: "0.0.7" },
  capabilities: { experimental: { pdxtraProtocolVersion: 99 }, textDocumentSync: 1 },
}));
connection.onNotification("textDocument/didOpen", () => process.exit(1));
connection.onRequest("shutdown", () => {
  writeFileSync("shutdown", "");
  // A failed shutdown must not disable the next restart.
  throw new Error("shutdown refused");
});
connection.onNotification("exit", () => process.exit(0));
connection.listen();

#!/usr/bin/env node
const { createMessageConnection } = require("vscode-jsonrpc/node");
const { writeFileSync } = require("node:fs");

const connection = createMessageConnection(process.stdin, process.stdout);
connection.onRequest("initialize", () => {
  const mode = process.env.PDX_TEST_SERVER;
  if (mode === "silent") return new Promise(() => {});

  return {
    serverInfo: { name: "pdx-lsp", version: "0.0.7" },
    capabilities: {
      experimental: { pdxtraProtocolVersion: mode === "wrong" ? 99 : 1 },
      textDocumentSync: 1,
    },
  };
});
connection.onNotification("initialized", async () => {
  writeFileSync("initialized", "");
  await connection.sendRequest("window/workDoneProgress/create", { token: 1 });
  await connection.sendNotification("$/progress", {
    token: 1,
    value: { kind: "begin", title: "Checking project", message: "Loading Stellaris" },
  });
});
connection.onRequest("shutdown", () => {
  writeFileSync("shutdown", "");
  throw new Error("shutdown refused");
});
connection.listen();

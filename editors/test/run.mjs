import { mkdtemp, mkdir, rm, symlink, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { runTests } from "@vscode/test-electron";

const root = await mkdtemp(join(tmpdir(), "pdxtra-test-"));
const project = join(root, "test mod");
const profile = join(root, "profile");
const extension = join(root, "extension");
const binaries = resolve(process.env.CARGO_TARGET_DIR ?? "../target", "debug");

try {
  await mkdir(project);
  await writeFile(join(project, "descriptor.mod"), 'name = "Plain mod"');
  // Exercise bundled discovery without changing the developer's editors/bin.
  await mkdir(extension);
  for (const name of ["package.json", "node_modules", "out", "syntaxes"]) {
    await symlink(resolve(name), join(extension, name));
  }
  await symlink(binaries, join(extension, "bin"));

  await runTests({
    version: "1.109.5",
    extensionDevelopmentPath: extension,
    extensionTestsPath: resolve("test/extension.cjs"),
    launchArgs: [project, "--disable-extensions", "--user-data-dir", profile],
  });
} finally {
  await rm(root, { recursive: true, force: true, maxRetries: 3 });
}

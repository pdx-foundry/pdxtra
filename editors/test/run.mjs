import { mkdtemp, mkdir, rm, symlink, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { runTests } from "@vscode/test-electron";

const root = await mkdtemp(join(tmpdir(), "pdxtra-test-"));
const project = join(root, "[4.6] test mod");
const cwtools = join(root, "cwtools");
const extension = join(root, "extension");
const binaries = resolve(process.env.CARGO_TARGET_DIR ?? "../target", "debug");

try {
  await mkdir(join(project, "events"), { recursive: true });
  await mkdir(join(project, "interface"));
  await writeFile(join(project, "interface/probe.gfx"), 'spriteTypes = { spriteType = { name = "GFX_base" } spriteType = { name = "GFX_new" parent = "GFX_base" } }');
  await writeFile(join(project, "events/owned.txt"), "country_event = {}");
  await writeFile(join(project, "events/another.txt"), "country_event = {}");
  await writeFile(join(project, "credits.txt"), "Credits");
  await writeFile(join(root, "outside.txt"), "Outside");
  await writeFile(join(project, "events/legacy.txt"), `country_event = {
    id = legacy.1
    immediate = { give_technology = { tech = tech_space_sciense_1 } }
}
`);
  await mkdir(cwtools);
  await writeFile(join(cwtools, "package.json"), JSON.stringify({
    publisher: "tboby", name: "cwtools-vscode", version: "1.0.0",
    engines: { vscode: "^1.91.0" }, main: "./extension.js", activationEvents: [],
    contributes: { languages: [{ id: "stellaris", filenames: ["owned.txt"] }] },
  }));
  await writeFile(join(cwtools, "extension.js"), "exports.activate = () => {};");

  await writeFile(join(project, "descriptor.mod"), 'name = "Plain mod"');
  // Exercise bundled discovery without changing the developer's editors/bin.
  await mkdir(extension);
  for (const name of ["package.json", "node_modules", "out", "syntaxes", "icons"]) {
    await symlink(resolve(name), join(extension, name));
  }
  await symlink(binaries, join(extension, "bin"));

  const workspace = join(root, "nested.code-workspace");
  await writeFile(workspace, JSON.stringify({
    folders: [{ path: project }, { path: join(project, "events") }],
  }));
  for (const choice of ["keep", "disable"]) {
    await runTests({
      version: "1.109.5",
      extensionDevelopmentPath: [extension, cwtools],
      extensionTestsEnv: {
        STELLARIS_PATH: join(root, "game"),
        PDX_TEST_CHOICE: choice,
        PDX_TEST_NODE: dirname(process.execPath),
      },
      extensionTestsPath: resolve("test/extension.cjs"),
      launchArgs: [choice === "keep" ? workspace : project, "--disable-extensions", "--user-data-dir", join(root, choice)],
    });
    await rm(join(project, ".vscode"), { recursive: true, force: true });
  }
  const rename = join(root, "rename");
  const game = join(root, "rename-game");
  await mkdir(game);
  await writeFile(join(game, "launcher-settings.json"), '{"version":"Test v4.6.2 (0abc)"}');
  await mkdir(join(rename, "src"), { recursive: true });
  await mkdir(join(rename, "events"));
  await writeFile(join(rename, "pdx.toml"), "");
  await writeFile(join(rename, "src/mod.pdx"), "country_flag = surveyed\nplanet_flag = surveyed\n# surveyed");
  await writeFile(join(rename, "events/use.txt"), "country_event = { id = test.1 immediate = { set_country_flag = surveyed } }");
  await runTests({
    version: "1.109.5",
    extensionDevelopmentPath: extension,
    extensionTestsEnv: { STELLARIS_PATH: game },
    extensionTestsPath: resolve("test/rename.cjs"),
    launchArgs: [rename, "--disable-extensions", "--user-data-dir", join(root, "rename-profile")],
  });
} finally {
  await rm(root, { recursive: true, force: true, maxRetries: 3 });
}

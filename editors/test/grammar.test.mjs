import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { createRequire } from "node:module";
import { test } from "node:test";
import oniguruma from "vscode-oniguruma";
import textmate from "vscode-textmate";
import manifest from "../package.json" with { type: "json" };

const require = createRequire(import.meta.url);
await oniguruma.loadWASM(readFileSync(require.resolve("vscode-oniguruma/release/onig.wasm")));

const [registration] = manifest.contributes.grammars;
const path = new URL(registration.path, new URL("../", import.meta.url));
const definition = textmate.parseRawGrammar(readFileSync(path, "utf8"), path.pathname);
const registry = new textmate.Registry({
  onigLib: Promise.resolve(oniguruma),
  loadGrammar: async (scope) => scope === definition.scopeName ? definition : null,
});
const grammar = await registry.loadGrammar(registration.scopeName);

test("both languages share the grammar and only .pdx has a file association", () => {
  assert.equal(registration.language, "pdxtra");
  assert.equal(registration.scopeName, "source.pdxtra");
  assert.deepEqual(definition.fileTypes, ["pdx"]);
  const [augmented, plain] = manifest.contributes.languages;
  assert.deepEqual(augmented.extensions, [".pdx"]);
  for (const theme of ["light", "dark"]) {
    const icon = new URL(augmented.icon[theme], new URL("../", import.meta.url));
    assert.match(readFileSync(icon, "utf8"), /<svg\b/);
  }
  assert.equal(plain.id, "pdxscript");
  assert.equal(plain.extensions, undefined);
  assert.equal(plain.configuration, augmented.configuration);
  assert.deepEqual(manifest.contributes.grammars[1], { ...registration, language: plain.id });
});

test("semantic roles inherit theme styles and provide TextMate fallbacks", () => {
  const { semanticTokenTypes, semanticTokenScopes: [{ scopes }] } = manifest.contributes;
  const types = new Map(semanticTokenTypes.map(({ id, superType }) => [id, superType]));
  assert.equal(types.size, semanticTokenTypes.length);
  for (const [id, base] of types) {
    assert.ok(base && !types.has(base), id);
    assert.ok(scopes[id]?.length, id);
  }
  for (const selector of Object.keys(scopes)) {
    assert.ok(types.has(selector.split(".")[0]), selector);
  }
  assert.notDeepEqual(scopes.pdxTrigger, scopes.pdxEffect);
  assert.ok(scopes["pdxGameId.declaration"]?.length);
  assert.notDeepEqual(scopes["pdxGameId.declaration"], scopes.pdxGameId);
});

function tokenize(source) {
  let stack = textmate.INITIAL;
  return source.split(/\r?\n/).map((line) => {
    const { tokens, ruleStack } = grammar.tokenizeLine(line, stack);
    stack = ruleStack;
    return tokens.map(({ startIndex, endIndex, scopes }) => ({
      text: line.slice(startIndex, endIndex).trim(),
      scopes,
    })).filter(({ text }) => text);
  });
}

function checkScopes(source, expected) {
  const tokens = tokenize(source).flat();
  for (const [text, scope] of Object.entries(expected)) {
    const matches = tokens.filter((token) => token.text === text);
    assert.ok(matches.length, "No token for " + text + " in " + source);
    for (const token of matches) {
      assert.equal(token.scopes.at(-1), scope + ".pdxtra", text + " in " + source);
    }
  }
}

test("plain PDXScript keeps native targets, parameters and regions", () => {
  const script = readFileSync(new URL("./plain.txt", import.meta.url), "utf8");
  checkScopes(script, {
    "event_target:probe": "source",
    "[[": "punctuation.section.region.begin",
    FLAG: "variable.parameter",
    "$FLAG$": "variable.parameter",
  });
  const brackets = tokenize(script).flat().filter(token => token.text === "]");
  assert.deepEqual(brackets.map(token => token.scopes.at(-1)), [
    "punctuation.separator.region.pdxtra", "punctuation.section.region.end.pdxtra",
  ]);
});

test("native script keeps the same scopes inside a macro", () => {
  const script = [
    "@rate = +0.5 # $ignored",
    'event_target:probe = { active = yes paused = no text = "a # b" }',
    "count < 1 count > 2 count <= 3 count >= -4 count != 5",
    "[[NAME] amount = @[ @rate * $NAME|2$ ] [[!SKIP] id = $NAME$ ] ]",
  ].join("\n");
  checkScopes(script, {
    "@rate": "variable.other.scripted",
    "=": "keyword.operator.assignment",
    "+0.5": "constant.numeric",
    "# $ignored": "comment.line.number-sign",
    "event_target:probe": "variable.other.property",
    "{": "punctuation.section.block.begin",
    active: "variable.other.property",
    yes: "constant.language.boolean",
    no: "constant.language.boolean",
    "a # b": "string.quoted.double",
    "}": "punctuation.section.block.end",
    "<": "keyword.operator.comparison",
    ">": "keyword.operator.comparison",
    "<=": "keyword.operator.comparison",
    ">=": "keyword.operator.comparison",
    "!=": "keyword.operator.comparison",
    "-4": "constant.numeric",
    "[[": "punctuation.section.region.begin",
    NAME: "variable.parameter",
    "!": "keyword.operator.logical",
    "@[": "punctuation.section.brackets.begin",
    "*": "keyword.operator.arithmetic",
    "$NAME|2$": "variable.parameter",
    "$NAME$": "variable.parameter",
  });

  assert.deepEqual(tokenize("macro! run() {\n" + script + "\n}").slice(1, -1), tokenize(script));
});

test("compact comparisons take priority over macro calls and control flow", () => {
  checkScopes("count!=2 if!=no\nnext=yes", {
    count: "variable.other.property",
    if: "variable.other.property",
    "!=": "keyword.operator.comparison",
    next: "variable.other.property",
  });
});

test("region boundaries ignore unmatched braces, strings, math and comments", () => {
  const lines = tokenize('[[NAME] key = { text = "]" math = @[ 2 ] # ]\n]\nnext = yes');
  assert.deepEqual(lines[1][0].scopes, [
    "source.pdxtra", "meta.region.pdxtra", "punctuation.section.region.end.pdxtra",
  ]);
  assert.deepEqual(lines[2][0].scopes, ["source.pdxtra", "variable.other.property.pdxtra"]);
});

test("a registry marker needs whitespace after the colon", () => {
  checkScopes("tech_echo: technology = {}", {
    tech_echo: "variable.other.property",
    ":": "punctuation.separator.registry",
    technology: "entity.name.type",
  });
  for (const line of ["target = event_target:probe", "event_target:probe = {}"]) {
    assert.ok(!tokenize(line).flat().some(({ scopes }) =>
      scopes.includes("punctuation.separator.registry.pdxtra")));
  }
});

test("native parameters, compiler variables and quoted literals", () => {
  checkScopes('x = $NAME$ y = $name z = $choice.reward text = "$name $NAME$"', {
    "$NAME$": "variable.parameter",
    "$choice.reward": "variable.other.readwrite",
  });
  checkScopes("x = $name", { "$name": "variable.other.readwrite" });
  checkScopes('text = "$name \\!{literal}"', {
    "$name": "string.quoted.double",
    "\\!{": "constant.character.escape",
  });
});

test("interpolation in keys and strings contains expressions", () => {
  checkScopes('tech_!{$ID}_!{$level}: technology = { name = "!{$name} !{$level + 1}" }', {
    "!{": "punctuation.section.interpolation.begin",
    "$ID": "variable.other.readwrite",
    "$level": "variable.other.readwrite",
    "$name": "variable.other.readwrite",
    "+": "keyword.operator.arithmetic",
    ":": "punctuation.separator.registry",
  });
});

test("module directives, type declarations and nested type arguments", () => {
  checkScopes("module = echo\noutput_name = zz_echo\npub type Reward = { costs: entries<token, entries<resource, float>> }", {
    module: "keyword.control.directive",
    output_name: "keyword.control.directive",
    pub: "storage.modifier",
    type: "storage.type",
    Reward: "entity.name.type",
    costs: "variable.other.property",
    ":": "punctuation.separator.type",
    entries: "entity.name.type",
    "<": "punctuation.definition.typeparameters.begin",
    resource: "entity.name.type",
    ">": "punctuation.definition.typeparameters.end",
  });
});

test("macro declarations, calls and grouped expressions", () => {
  checkScopes("macro = yes", { macro: "variable.other.property" });
  checkScopes("macro! scale($n = ($base ** 2), $unit: int) {}", {
    "$n": "variable.parameter.function",
    "$base": "variable.other.readwrite",
    "**": "keyword.operator.arithmetic",
    "$unit": "variable.parameter.function",
  });
  checkScopes("pub macro! ladder($level: int = 1) { $ID: echo::ladder! = { level = ($level + 1) } study! = tech_echo }", {
    pub: "storage.modifier",
    "macro!": "storage.type.function",
    ladder: "entity.name.function",
    int: "entity.name.type",
    "$ID": "variable.other.readwrite",
    "echo::ladder!": "entity.name.function.macro",
    "study!": "entity.name.function.macro",
    "+": "keyword.operator.arithmetic",
  });
  checkScopes("cost = ($base * $level)", {
    "(": "punctuation.section.group.begin",
    "*": "keyword.operator.arithmetic",
    ")": "punctuation.section.group.end",
  });
});

test("loops and conditions use comparisons instead of type arguments", () => {
  checkScopes("for! $i in 1..=5 { if! $i < 2 { continue! } else_if! $i > 3 { break! } else! {} }", {
    "for!": "keyword.control.loop",
    in: "keyword.control.loop",
    "..=": "keyword.operator.range",
    "if!": "keyword.control.conditional",
    "<": "keyword.operator.comparison",
    "continue!": "keyword.control.loop",
    "else_if!": "keyword.control.conditional",
    ">": "keyword.operator.comparison",
    "break!": "keyword.control.loop",
    "else!": "keyword.control.conditional",
  });
});

test("scope casts and scripted functions", () => {
  checkScopes("from as country = {}", {
    from: "variable.other.property",
    as: "keyword.operator.cast",
    country: "entity.name.type",
  });
  for (const kind of ["scripted_trigger", "scripted_effect"]) {
    checkScopes(kind + " check<country>(FLAG: country_flag) { flag = $FLAG$ }", {
      [kind]: "storage.type.function",
      check: "entity.name.function",
      country: "entity.name.type",
      FLAG: "variable.parameter.function",
      country_flag: "entity.name.type",
      "$FLAG$": "variable.parameter",
    });
  }
});

function formatToken({ text, scopes }) {
  // Omit the common root and language suffix.
  const names = scopes.slice(1).map((scope) => scope.replace(/\.pdxtra$/, ""));
  return names.length ? text + "[" + names.join(" ") + "]" : text;
}

function formatLine(tokens) {
  return tokens.map(formatToken).join(" ");
}

for (const file of ["echo.pdx", "mapped-event-options.pdx", "research-grants.pdx"]) {
  test(file, (t) => {
    const path = new URL("../../docs/augmented-pdxscript/" + file, import.meta.url);
    const lines = tokenize(readFileSync(path, "utf8"));
    t.assert.snapshot(lines, { serializers: [(lines) => lines.map(formatLine).join("\n")] });
  });
}

test("a parameter default stops at the closing quote", () => {
  checkScopes('text = "$RATE|label" next = "$NAME$"', {
    next: "variable.other.property",
    "$NAME$": "variable.parameter",
  });
});

test("the first closing bracket ends native math", () => {
  for (const source of ["@[ #text ]", "@[ (1 + 2 ]", "@\\[ $AMOUNT|3$ + @rate ]"]) {
    checkScopes("x = " + source + "\nnext = yes", {
      "]": "punctuation.section.brackets.end",
      next: "variable.other.property",
    });
  }
});

test("a pending scalar cannot start a registry marker or a cast", () => {
  for (const source of ["name = token: tier = 2", "name = # comment\ntoken: tier = 2"]) {
    checkScopes(source, { "token:": "source", tier: "variable.other.property" });
  }
  checkScopes("from as country = yes", { country: "variable.other.property" });
  checkScopes("name = from as country = {}", { country: "variable.other.property" });
});

test("a macro's default block contains native entries", () => {
  checkScopes("macro! grant($reward: entries<resource, float> = { energy = 10 nested = { flag = yes } }, $n: int) {}", {
    energy: "variable.other.property",
    flag: "variable.other.property",
    yes: "constant.language.boolean",
    "$n": "variable.parameter.function",
  });
});

test("native scalar scopes cover whole words", () => {
  checkScopes("a = no-one b = foo-123 c = @rate-one", {
    "no-one": "source",
    "foo-123": "source",
    "@rate-one": "variable.other.scripted",
  });
  checkScopes("result = ($n-123)", { "-": "keyword.operator.arithmetic", "123": "constant.numeric" });
});

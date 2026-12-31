"""Run after cargo build -p pdx-cli -p pdx-lsp from the workspace root."""

import json
import os
from pathlib import Path
import subprocess
import tempfile
import unittest

import editor_project

BIN = Path(os.environ.get("CARGO_TARGET_DIR", "target")).resolve() / "debug"
SOURCE = (
    "# Échos de la résonance\ntech_probe: tecnology = { }\ntech_écho: tecnology = { }\n"
)


def send(process, message):
    data = json.dumps({"jsonrpc": "2.0", **message}).encode()
    process.stdin.write(f"Content-Length: {len(data)}\r\n\r\n".encode() + data)
    process.stdin.flush()


def receive(process):
    stream = process.stdout
    length = int(stream.readline().decode().removeprefix("Content-Length: "))
    if stream.readline() != b"\r\n":
        raise ValueError("Invalid frame")
    return json.loads(stream.read(length))


def session(env, script, wait_for=None):
    with subprocess.Popen(
        [BIN / "pdx-lsp"], stdin=subprocess.PIPE, stdout=subprocess.PIPE, env=env
    ) as process:
        for message in script:
            if message["method"] == "shutdown":
                send(process, {"method": "pdxtra/waitForDiagnostics", "id": 99})
                replies = []
                pending = {99}
                if wait_for is not None:
                    pending.add(wait_for)
                while pending:
                    event = receive(process)
                    pending.discard(event.get("id"))
                    if event.get("id") == 99:
                        assert "result" in event, event
                    else:
                        replies.append(event)
            send(process, message)
        replies.append(receive(process))
        assert process.wait(timeout=10) == 0
        return replies


def position(data, offset, encoding):
    prefix = data[:offset].decode()
    column = prefix.split("\n")[-1]
    units = (
        len(column.encode())
        if encoding == "utf-8"
        else len(column.encode("utf-16-le")) // 2
    )
    return {"line": prefix.count("\n"), "character": units}


def decode_tokens(source, data, legend, encoding="utf-16"):
    """Validate relative positions against visible lines and decode each name."""
    assert len(data) % 5 == 0
    codec, scale = ("utf-8", 1) if encoding == "utf-8" else ("utf-16-le", 2)
    lines = [line.encode(codec) for line in source.splitlines()]
    line = column = end = 0
    tokens = []
    for i in range(0, len(data), 5):
        rows, delta, length, kind, modifiers = data[i:i+5]
        line += rows
        column = delta if rows else column + delta
        assert column >= (0 if rows else end)
        end = column + length
        assert length > 0 and end * scale <= len(lines[line])
        text = lines[line][column * scale:end * scale].decode(codec)
        assert modifiers < 1 << len(legend["tokenModifiers"])
        tokens.append((text, legend["tokenTypes"][kind], modifiers))
    return tokens


class SavedProject(unittest.TestCase):
    maxDiff = None

    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.use_project(Path(temp.name).resolve() / "test mod")
        (self.root / "src").mkdir(parents=True)
        (self.root / "src/mod.pdx").write_bytes(SOURCE.encode())
        (self.root / "pdx.toml").write_bytes(b"")
        (self.root / "events").mkdir()
        (self.root / "events/broken.txt").write_bytes(b"country_event = {")

    def use_project(self, root):
        self.root = root
        self.game = root.parent / "game"
        self.env = dict(os.environ, HOME=str(root.parent), USERPROFILE=str(root.parent),
                        STELLARIS_PATH=str(self.game))

    def check_session(self, encoding, files):
        capabilities = {}
        if encoding == "utf-8":
            capabilities["general"] = {"positionEncodings": ["utf-16", "utf-8"]}
        params = {
            "capabilities": capabilities,
            "processId": None,
            "rootUri": None,
            "workspaceFolders": [{"uri": (self.root / "src").as_uri(), "name": "mod"}],
        }
        init, *events, shutdown = session(
            self.env,
            [
                {"method": "initialize", "params": params, "id": 1},
                {"method": "initialized", "params": {}},
                {"method": "shutdown", "id": 2},
                {"method": "exit"},
            ],
        )
        self.assertEqual(init["id"], 1)
        self.assertEqual(
            init["result"]["capabilities"],
            {
                "positionEncoding": encoding,
                "textDocumentSync": {"openClose": True, "change": 2},
                "codeActionProvider": True,
                "completionProvider": {"triggerCharacters": [":"]},
                "hoverProvider": True,
                "definitionProvider": True,
                "referencesProvider": True,
                "documentSymbolProvider": True,
                "workspaceSymbolProvider": True,
                "executeCommandProvider": {"commands": ["pdxtra.downloadRules"]},
                "experimental": {"pdxtraProtocolVersion": 1, "workspaceIsProjectRoot": True},
            },
        )
        self.assertEqual(shutdown, {"jsonrpc": "2.0", "id": 2, "result": None})
        status = [e["params"] for e in events if e["method"] == "pdxtra/status"]
        reduced = not self.game.exists() and "src/mod.pdx" in files
        if "src/mod.pdx" not in files:
            self.assertEqual([s["reduced"] for s in status], [True])
            self.assertIn("configuration", status[0]["reason"])
        elif self.game.exists():
            self.assertEqual([s["reduced"] for s in status], [True, False])
        else:
            self.assertEqual(len(status), int(reduced))
        if reduced:
            self.assertIs(status[0]["reduced"], True)
            self.assertIn("Stellaris", status[0]["reason"])

        cli = subprocess.run(
            [BIN / "pdx", "check", "--json"] + (["--reduced"] if reduced else []),
            env=self.env,
            cwd=self.root,
            stdout=subprocess.PIPE,
            timeout=30,
        )
        report = json.loads(cli.stdout)
        if "src/mod.pdx" in files:
            self.assertIn(cli.returncode, (0, 1))
            self.assertTrue(report["complete"])
            self.assertEqual(report["reduced"], reduced)

        def location(source):
            path = self.root / source["path"]
            data = path.read_bytes()
            return {
                "uri": path.as_uri(),
                "range": {
                    key: position(data, offset, encoding)
                    for key, offset in source["range"].items()
                },
            }

        # Each publication replaces the previous report for that URI, including
        # the local results sent while the game and dependencies were loading.
        reports = {
            e["params"]["uri"]: e["params"]["diagnostics"]
            for e in events
            if e["method"] == "textDocument/publishDiagnostics"
        }
        self.assertCountEqual(reports, [(self.root / f).as_uri() for f in files])
        expected = []
        for d in report["diagnostics"]:
            # The CLI reports project status alongside file diagnostics.
            if "path" not in d:
                self.assertIn(d["code"], ("reduced-checks", "rules-version"))
                continue
            expected.append({
                **location(d),
                "code": d["code"],
                "message": d["message"],
                "severity": {"error": 1, "warning": 2, "info": 3}[d["severity"]],
                "arguments": d.get("arguments"),
                "related": [location(loc) for loc in d["related"]],
            })
        actual = [
            {
                "uri": uri,
                "range": d["range"],
                "code": d["code"],
                "message": d["message"],
                "severity": d["severity"],
                "arguments": d.get("data", {}).get("arguments"),
                "related": [info["location"] for info in d.get("relatedInformation", [])],
            }
            for uri, diagnostics in reports.items()
            for d in diagnostics
        ]
        self.assertCountEqual(actual, expected)
        return {file: reports[(self.root / file).as_uri()] for file in files}

    def start_live(self, encoding="utf-16", workspace=None, plain=True, definitions=False, static=False, tokens=False, hints=False, apply_edits=True, extra_token_types=(), snippets=False, links=False, documentation=False):
        self.entry = self.root / "src/mod.pdx"
        self.live = subprocess.Popen(
            [BIN / "pdx-lsp"], stdin=subprocess.PIPE, stdout=subprocess.PIPE, env=self.env
        )
        self.addCleanup(self.stop_live, self.live)
        self.registered = False
        self.selectors = {}
        self.reports = {}
        self.fresh_reports = {}
        self.init = [
            {"method": "initialize", "id": 1, "params": {
                "rootUri": (workspace or self.root).as_uri(),
                "initializationOptions": {"plainGameFiles": plain},
                "capabilities": {
                    "general": {"positionEncodings": [encoding]},
                    "textDocument": {"synchronization": {"dynamicRegistration": True}},
                    "workspace": {"didChangeWatchedFiles": {"dynamicRegistration": True},
                                  "workspaceEdit": {"documentChanges": True}, "applyEdit": apply_edits},
                },
            }},
            {"method": "initialized", "params": {}},
        ]
        if hints:
            self.hint_refreshes = 0
            caps = self.init[0]["params"]["capabilities"]
            caps["workspace"]["inlayHint"] = {"refreshSupport": True}
            caps["textDocument"]["inlayHint"] = {"dynamicRegistration": not static}
        if tokens:
            self.refreshes = 0
            self.init[0]["params"]["capabilities"]["workspace"]["semanticTokens"] = {"refreshSupport": True}
            self.init[0]["params"]["capabilities"]["textDocument"]["semanticTokens"] = {
                "dynamicRegistration": not static, "requests": {"full": True}, "formats": ["relative"],
                "tokenTypes": ["function", "type", "parameter", "property", "variable", "enumMember", *extra_token_types],
                "tokenModifiers": ["declaration"],
            }
        if documentation:
            self.init[0]["params"]["initializationOptions"]["documentation"] = True
        if static:
            params = self.init[0]["params"]
            params["initializationOptions"]["projectFiles"] = True
            params["capabilities"]["textDocument"]["synchronization"]["dynamicRegistration"] = False
        if definitions:
            self.init[0]["params"]["initializationOptions"]["projectFiles"] = True
            if links:
                self.init[0]["params"]["initializationOptions"]["referenceRanges"] = True
            text = self.init[0]["params"]["capabilities"]["textDocument"]
            text["hover"] = {"dynamicRegistration": True}
            text["completion"] = {"dynamicRegistration": True, "completionItem": {"snippetSupport": snippets}}
            text["definition"] = {"dynamicRegistration": True, "linkSupport": links}
            text["rename"] = {"dynamicRegistration": True}
            text["references"] = {"dynamicRegistration": True}
            text["documentSymbol"] = {"dynamicRegistration": True, "hierarchicalDocumentSymbolSupport": True}
        for message in self.init:
            self.send(message)
        self.step()
        self.assertTrue(self.registered)

    def send(self, message):
        send(self.live, message)

    def stop_live(self, process):
        self.live = process
        self.send({"method": "shutdown", "id": 2})
        self.send({"method": "exit"})
        self.live.communicate(timeout=10)
        self.assertEqual(self.live.returncode, 0)

    def reference_reports(self):
        # Undo, reopen and watch events often revisit the same saved files.
        # Each live session has its own workspace, encoding and game fixture.
        files = tuple(
            (str(path), path.read_bytes())
            for root in (self.root, self.game)
            for path in sorted(root.rglob("*"))
            if path.is_file()
        )
        if files not in self.fresh_reports:
            fresh = session(self.env, self.init + [
                {"method": "shutdown", "id": 2}, {"method": "exit"}
            ])
            self.fresh_reports[files] = {
                e["params"]["uri"]: e["params"]["diagnostics"] for e in fresh
                if e.get("method") == "textDocument/publishDiagnostics"
            }
        return self.fresh_reports[files]

    def handle_registration(self, event):
        if event.get("id") == 1 and "result" in event:
            self.inlay_provider = event["result"]["capabilities"].get("inlayHintProvider")
            provider = event["result"]["capabilities"].get("semanticTokensProvider")
            if provider:
                self.legend = provider["legend"]
        if event.get("method") == "workspace/inlayHint/refresh":
            self.hint_refreshes += 1
            self.send({"id": event["id"], "result": None})
        if event.get("method") == "workspace/semanticTokens/refresh":
            self.refreshes += 1
            self.send({"id": event["id"], "result": None})
        if event.get("method") == "pdxtra/projectFiles":
            self.selected = {Path(path) for path in event["params"]["paths"]}
        if event.get("method") == "pdxtra/status":
            self.status = event["params"]
        if event.get("method") == "client/registerCapability":
            for registration in event["params"]["registrations"]:
                options = registration["registerOptions"]
                method = registration["method"]
                if method == "workspace/didChangeWatchedFiles":
                    self.registered = True
                    self.glob = options["watchers"][0]["globPattern"]
                    continue
                if method == "textDocument/semanticTokens":
                    self.legend = options["legend"]
                selector, = options["documentSelector"]
                self.assertEqual(set(selector), {"scheme", "pattern"})
                self.assertEqual(selector["scheme"], "file")
                if method == "textDocument/didChange":
                    self.assertEqual(options["syncKind"], 2)
                self.assertNotIn(registration["id"], self.selectors)
                self.selectors[registration["id"]] = (method, selector["pattern"])
            self.send({"id": event["id"], "result": None})
        if event.get("method") == "client/unregisterCapability":
            for registration in event["params"]["unregisterations"]:
                method, _ = self.selectors.pop(registration["id"])
                self.assertEqual(method, registration["method"])
            self.send({"id": event["id"], "result": None})

    def step(self, method=None, params=None, overlay=None):
        if method:
            self.send({"method": method, "params": params})
        self.send({"method": "pdxtra/waitForDiagnostics", "id": 99})
        changed = {}
        while True:
            event = receive(self.live)
            if event.get("id") == 99:
                self.assertIn("result", event)
                break
            self.handle_registration(event)
            if event.get("method") == "textDocument/publishDiagnostics":
                report = event["params"]
                changed[report["uri"]] = report
                self.reports[report["uri"]] = report["diagnostics"]
            self.assertNotEqual(event.get("method"), "window/showMessage", event)

        # Materialize the editor view only while the live process is idle.
        if overlay:
            path, text = overlay
            saved = path.read_bytes()
            path.write_bytes(text.encode())
        try:
            expected = self.reference_reports()
        finally:
            if overlay:
                path.write_bytes(saved)
        for uri in self.reports.keys() | expected.keys():
            self.assertEqual(self.reports.get(uri, []), expected.get(uri, []))
        return changed

    def hover(self, path, token, encoding="utf-16", source=None):
        data = (source if source is not None else path.read_text(encoding="utf-8-sig")).encode()
        start = data.rindex(token.encode())
        span = {"start": position(data, start, encoding),
                "end": position(data, start + len(token.encode()), encoding)}
        result = self.request("textDocument/hover", {
            "textDocument": {"uri": path.as_uri()}, "position": span["start"],
        })["result"]
        if result is None:
            return None
        self.assertEqual(result["range"], span)
        self.assertEqual(result["contents"]["kind"], "plaintext")
        return result["contents"]["value"]

    def hints(self, path, source, encoding="utf-16", start=0, end=None):
        data = source.encode()
        return self.request("textDocument/inlayHint", {
            "textDocument": {"uri": path.as_uri()},
            "range": {"start": position(data, start, encoding),
                      "end": position(data, len(data) if end is None else end, encoding)},
        })["result"]

    def test_scope_hints(self):
        entry = self.root / "src/mod.pdx"
        plain = self.root / "events/legacy.txt"
        source = ('country_event = { id = test.1 desc = "🌍" immediate = { capital_scope = { '
                  'set_planet_flag = seen owner = { set_country_flag = seen } } } }')
        plain.write_text(source, encoding="utf-8")
        entry.write_text(source.replace("test.1", "test.2"), encoding="utf-8")
        for encoding in ("utf-8", "utf-16"):
            static = encoding == "utf-16"
            self.start_live(encoding, static=static, hints=True)
            self.assertEqual(self.inlay_provider, True if static else None)
            for path in (entry, plain):
                if not static:
                    self.assertIn(("textDocument/inlayHint", path.as_posix()), self.selectors.values())
                text = path.read_text(encoding="utf-8")
                self.send({"method": "textDocument/didOpen", "params": {"textDocument": {
                    "uri": path.as_uri(), "version": 1, "languageId": "pdxtra", "text": text}}})
                for version in (1, 2):
                    if version == 2:
                        text = "# unsaved\n" + text
                        self.send({"method": "textDocument/didChange", "params": {
                            "textDocument": {"uri": path.as_uri(), "version": version},
                            "contentChanges": [{"text": text}]}})
                    data = text.encode()
                    capital, owner = [data.index(key) + len(key) for key in (b"capital_scope = {", b"owner = {")]
                    expected = [{"position": position(data, offset, encoding), "label": label, "paddingLeft": True}
                                for offset, label in [(capital, "colony"), (owner, "country")]]
                    self.assertEqual(self.hints(path, text, encoding), expected)
                    self.assertEqual(self.hints(path, text, encoding, capital, owner), expected[:1])
                    self.assertEqual(self.hints(path, text, encoding, owner, owner), [])
                    self.assertIn("Current scope: colony", self.hover(path, "set_planet_flag", encoding, text))
                    self.assertIn("Current scope: country", self.hover(path, "set_country_flag", encoding, text))
                self.send({"method": "textDocument/didClose", "params": {"textDocument": {"uri": path.as_uri()}}})
                self.assertEqual(self.hints(path, text, encoding), [])

    def test_previous_scope_override_does_not_change_current_scope(self):
        source = "country_event = { id = test.1 immediate = { set_country_flag = seen } }"
        (self.root / "src/mod.pdx").write_text(source)
        (self.root / "pdx.toml").write_text('[rules.overrides]\n"event.immediate" = { prev = "species" }')
        self.start_live(hints=True)
        self.step("textDocument/didOpen", {"textDocument": {
            "uri": self.entry.as_uri(), "version": 1, "languageId": "pdxtra", "text": source}})
        self.assertIn("Current scope: country", self.hover(self.entry, "set_country_flag"))
        self.assertEqual(self.hints(self.entry, source), [])

    def test_scope_hint_contract(self):
        source = "ship_event = { id = test.1 from = system trigger = { from = { is_inside_nebula = yes } } }"
        (self.root / "src/mod.pdx").write_text(source)
        self.start_live(hints=True)
        self.send({"method": "textDocument/didOpen", "params": {"textDocument": {
            "uri": self.entry.as_uri(), "version": 1, "languageId": "pdxtra", "text": source}}})
        for version, scope in enumerate(("system", "country", "unknown"), 1):
            text = source.replace("from = system", "" if scope == "unknown" else "from = " + scope)
            if version > 1:
                self.send({"method": "textDocument/didChange", "params": {
                    "textDocument": {"uri": self.entry.as_uri(), "version": version},
                    "contentChanges": [{"text": text}]}})
            self.assertIn("Current scope: " + scope, self.hover(self.entry, "is_inside_nebula", source=text))
            self.assertEqual([h["label"] for h in self.hints(self.entry, text)], [] if scope == "unknown" else [scope])

    def tokens(self, path, source, encoding="utf-16"):
        response = self.request("textDocument/semanticTokens/full", {"textDocument": {"uri": path.as_uri()}})
        return decode_tokens(source, response["result"]["data"], self.legend, encoding)

    def test_semantic_tokens(self):
        entry = self.root / "src/mod.pdx"
        loc = self.root / "localisation/test_l_english.yml"
        gfx = self.root / "interface/probe.gfx"
        plain = self.root / "events/event.txt"
        script = Path(__file__).with_name("echo.pdx").read_text()
        source = ('country_event = { id = probe.1 desc = "Échos 🌍" title = title_key }\r\n'
                  '# title_key $title_key$\r\n' + script.replace("\n", "\r\n"))
        files = {
            entry: source,
            plain: "country_event = { id = probe.2 title = title_key }",
            loc: 'l_english:\r\n title_key:0 "Échos 🌍"\r\n other:0 "Échos 🌍 $title_key$"',
            gfx: 'spriteTypes = { spriteType = { name = "GFX_base" } spriteType = { name = "GFX_new" parent = "GFX_base" } }',
        }
        for path, content in files.items():
            path.parent.mkdir(exist_ok=True)
            path.write_bytes(content.encode("utf-8-sig" if path == loc else "utf-8"))
        for encoding in ("utf-8", "utf-16"):
            self.start_live(encoding, tokens=True, static=encoding == "utf-16")
            for path, content in files.items():
                self.send({"method": "textDocument/didOpen", "params": {"textDocument": {
                    "uri": path.as_uri(), "version": 1, "languageId": "pdxtra", "text": content,
                }}})
            tokens = self.tokens(entry, source, encoding)
            self.assertIn(("echo_can_listen", "function", 1), tokens)
            self.assertIn(("echo_can_listen", "function", 0), tokens)
            self.assertIn(("FLAG", "parameter", 1), tokens)
            self.assertIn(("FLAG", "parameter", 0), tokens)
            self.assertIn(("title", "property", 0), tokens)
            self.assertEqual([t for t in tokens if t[0] == "title_key"], [("title_key", "enumMember", 0)])
            self.assertIn(("title_key", "enumMember", 0), self.tokens(plain, files[plain], encoding))
            self.assertIn(("GFX_base", "type", 0), self.tokens(gfx, files[gfx], encoding))
            self.assertEqual(self.tokens(loc, files[loc], encoding), [
                ("title_key", "enumMember", 1), ("other", "enumMember", 1), ("title_key", "enumMember", 0)])
            self.request("pdxtra/waitForDiagnostics", {})
            refreshes = self.refreshes
            edited = source.replace("title_key", '"title_key"', 1)
            self.send({"method": "textDocument/didChange", "params": {
                "textDocument": {"uri": entry.as_uri(), "version": 2}, "contentChanges": [{"text": edited}]}})
            self.assertEqual(self.tokens(entry, edited, encoding), [t for t in tokens if t[0] != "title_key"])
            self.request("pdxtra/waitForDiagnostics", {})
            self.assertGreater(self.refreshes, refreshes)

    def test_semantic_tokens_expansions_and_targets(self):
        inline = self.root / "common/inline_scripts/check.txt"
        inline.parent.mkdir(parents=True)
        check = "ROOT = { has_technology = tech_probe }"
        inline.write_text(check)
        source = """tech_probe: technology = { name = shared }
probe: scripted_trigger = { inline_script = check }
event_target = { name = friend scope = country }
country_event = { id = test.1 immediate = {
    save_event_target_as = friend
    event_target:friend = { set_country_flag = seen }
} }"""
        (self.root / "src/mod.pdx").write_text(source)
        self.start_live(tokens=True, extra_token_types=["pdxScopeSlot", "pdxTrigger"])
        for path, text in [(inline, check), (self.entry, source)]:
            self.send({"method": "textDocument/didOpen", "params": {"textDocument": {
                "uri": path.as_uri(), "version": 1, "languageId": "pdxtra", "text": text,
            }}})
        self.assertEqual(self.tokens(inline, check), [
            ("ROOT", "pdxScopeSlot", 0), ("has_technology", "pdxTrigger", 0), ("tech_probe", "type", 0)])
        tokens = self.tokens(self.entry, source)
        self.assertIn(("shared", "enumMember", 0), tokens)
        self.assertEqual([t for t in tokens if t[0] == "friend"], [
            ("friend", "variable", 1), ("friend", "variable", 1), ("friend", "variable", 0)])

    def test_semantic_token_roles(self):
        source = '''namespace = echo
@base_cost = 1200
country_flag = heard
event_target = { name = friend scope = country }
tech_echo: technology = {
    name = "Écho 🌍 $title_key$"
    area = physics
    cost = @base_cost
    modifier = { country_unity_produces_mult = 0.5 }
    weight_modifier = { factor = 2 }
}
scripted_trigger can_listen<country>(FLAG: country_flag) {
    has_country_flag = $FLAG$
}
scripted_effect remember<country>() { set_country_flag = heard }
country_event = {
    id = echo.1
    from = system
    title = title_key
    desc = "has_technology = tech_echo"
    trigger = {
        can_listen = { FLAG = heard }
        has_technology = "tech_echo"
        exists = "ROOT.capital_scope"
        exists = hidden:PREV.PREV.owner?
        check_modifier_value = { modifier = country_unity_produces_mult value > 1 }
        has_country_flag = "heard@this.owner"
        from = { is_inside_nebula = yes }
    }
    immediate = {
        save_event_target_as = friend@this
        event_target:friend.capital_scope = { owner = { remember = yes } }
        set_variable = { which = count value = 2 }
        export_trigger_value_to_variable = { trigger = num_pops variable = people }
        country_event = { id = echo.1 }
    }
}
# owner = { set_country_flag = heard }
'''
        (self.root / "src/mod.pdx").write_text(source, encoding="utf-8")
        roles = ["pdxTrigger", "pdxEffect", "pdxModifier", "pdxScopeSlot", "pdxScopeLink",
                 "pdxGameId", "pdxLocalization", "pdxFlag", "pdxEventTarget", "pdxScriptedVariable"]
        for encoding in ("utf-8", "utf-16"):
            self.start_live(encoding, tokens=True, static=encoding == "utf-16",
                            extra_token_types=["namespace", "keyword", *roles])
            self.send({"method": "textDocument/didOpen", "params": {"textDocument": {
                "uri": self.entry.as_uri(), "version": 1, "languageId": "pdxtra", "text": source,
            }}})
            tokens = self.tokens(self.entry, source, encoding)
            self.assertEqual(set(self.legend["tokenTypes"]), {kind for _, kind, _ in tokens})
            self.assertEqual(len(set(self.legend["tokenTypes"])), len(self.legend["tokenTypes"]))

            def uses(text):
                return [(kind, decl) for name, kind, decl in tokens if name == text]

            for name, kind in [
                ("can_listen", "pdxTrigger"), ("remember", "pdxEffect"), ("base_cost", "pdxScriptedVariable"),
                ("tech_echo", "pdxGameId"), ("echo.1", "pdxGameId"), ("from", "pdxScopeSlot"),
            ]:
                self.assertEqual(uses(name), [(kind, 1), (kind, 0)], name)
            self.assertEqual(uses("friend"), [("pdxEventTarget", 1), ("pdxEventTarget", 1), ("pdxEventTarget", 0)])
            self.assertEqual(uses("FLAG"), [("parameter", 1), ("parameter", 0), ("parameter", 0)])
            self.assertEqual(uses("heard"), [("pdxFlag", 1)] * 2 + [("pdxFlag", 0)] * 2)
            self.assertEqual(uses("country_event"), [("type", 0), ("pdxEffect", 0)])
            self.assertEqual(uses("title_key"), [("pdxLocalization", 0)] * 2)
            self.assertEqual(uses("capital_scope"), [("pdxScopeLink", 0)] * 2)
            self.assertEqual(uses("PREV"), [("pdxScopeSlot", 0)] * 2)
            self.assertEqual(uses("this"), [("pdxScopeSlot", 0)] * 2)
            self.assertEqual(uses("owner"), [("pdxScopeLink", 0)] * 3)
            self.assertEqual(uses("country_unity_produces_mult"), [("pdxModifier", 0)] * 2)
            self.assertEqual(uses("num_pops"), [("pdxTrigger", 0)])
            self.assertEqual(uses("factor"), [("property", 0)])
            self.assertEqual(uses("count"), [("variable", 1)])
            self.assertEqual(uses("echo"), [("namespace", 1)])
            for name, kind in [
                ("ROOT", "pdxScopeSlot"), ("system", "type"),
                ("has_technology", "pdxTrigger"), ("set_country_flag", "pdxEffect"),
                ("physics", "enumMember"),
                ("technology", "type"), ("area", "property"), ("name", "property"),
            ]:
                self.assertIn((name, kind, 0), tokens, name)
            self.assertFalse(uses("yes"))

            changed = source.replace("area = physics", "area = nonexistent").replace("ROOT.capital_scope", "ROOT.unknown")
            changed = changed.replace("heard@this.owner", "heard@unknown")
            self.send({"method": "textDocument/didChange", "params": {
                "textDocument": {"uri": self.entry.as_uri(), "version": 2}, "contentChanges": [{"text": changed}]}})
            tokens = self.tokens(self.entry, changed, encoding)
            self.assertFalse(uses("nonexistent"))
            self.assertFalse(uses("ROOT"))
            self.assertFalse(uses("unknown"))

    def test_semantic_tokens_show_written_arguments(self):
        source = """@target = friend
@tech = tech_space_science_1
scripted_trigger can_use<country>(TARGET: scope<country>, ID: technology) {
    $TARGET$ = { has_technology = $ID$ }
}
country_event = {
    id = test.1
    trigger = { can_use = { TARGET = ROOT ID = @tech } }
    immediate = { save_event_target_as = @target }
}"""
        (self.root / "src/mod.pdx").write_text(source)
        self.start_live(tokens=True, extra_token_types=[
            "pdxScopeSlot", "pdxEventTarget", "pdxScriptedVariable", "pdxGameId"])
        self.send({"method": "textDocument/didOpen", "params": {"textDocument": {
            "uri": self.entry.as_uri(), "version": 1, "languageId": "pdxtra", "text": source,
        }}})
        tokens = self.tokens(self.entry, source)
        self.assertIn(("ROOT", "pdxScopeSlot", 0), tokens)
        for name in ("tech", "target"):
            self.assertEqual([t for t in tokens if t[0].lstrip("@") == name], [
                (name, "pdxScriptedVariable", 1), (name, "pdxScriptedVariable", 0)])

    def test_semantic_tokens_close(self):
        self.start_live(tokens=True)
        source = "tech_echo: technology = {}"
        self.send({"method": "textDocument/didOpen", "params": {"textDocument": {
            "uri": self.entry.as_uri(), "version": 1, "languageId": "pdxtra", "text": source,
        }}})
        self.assertIn(("tech_echo", "type", 1), self.tokens(self.entry, source))
        self.send({"method": "textDocument/didClose", "params": {"textDocument": {"uri": self.entry.as_uri()}}})
        self.assertEqual(self.tokens(self.entry, source), [])

    def test_semantic_tokens_plain_disabled(self):
        self.start_live(plain=False, tokens=True, hints=True)
        plain = self.root / "events/broken.txt"
        self.assertNotIn(("textDocument/semanticTokens", plain.as_posix()), self.selectors.values())
        self.assertIn(("textDocument/semanticTokens", self.entry.as_posix()), self.selectors.values())
        self.assertEqual(self.tokens(plain, ""), [])
        self.assertNotIn(("textDocument/inlayHint", plain.as_posix()), self.selectors.values())
        self.assertEqual(self.hints(plain, ""), [])

    def test_hover_scope_and_signature(self):
        source = Path(__file__).with_name("echo.pdx").read_text()
        (self.root / "src/mod.pdx").write_text(source)
        self.start_live()
        good = self.hover(self.entry, "set_country_flag")
        self.assertIn("Sets an arbitrarily-named flag", good)
        self.assertIn("Value: value_set[country_flag]", good)
        self.assertIn("Required scope (this): country", good)
        self.assertIn("Current scope: country", good)
        self.assertNotIn("mismatch", good)
        script = self.hover(self.entry, "echo_can_listen")
        self.assertIn("scripted_trigger", script)
        self.assertIn("FLAG: country_flag (required)", script)
        edited = source.replace("FLAG", "MARK").replace("fromfrom = {\n            set_country_flag = echo_heard",
                                                       "set_country_flag = echo_heard fromfrom = {")
        self.send({"method": "textDocument/didOpen", "params": {"textDocument": {
            "uri": self.entry.as_uri(), "version": 1, "languageId": "pdxtra", "text": edited,
        }}})
        bad = self.hover(self.entry, "set_country_flag", source=edited)
        self.assertIn("Scope mismatch", bad)
        self.assertIn("Required scope (this): country", bad)
        self.assertIn("Current scope: ship", bad)
        self.assertNotIn("fromfrom", bad)
        self.assertIn("MARK: country_flag (required)", self.hover(self.entry, "echo_can_listen", source=edited))

    def test_hover_translations(self):
        source = ('country_event = { id = echo.2 title = "echo.2.reply" desc = "Échos 🌍 $echo.2.reply$" '
                  'option = { name = { key = echo.2.reply english = "Say the words." french = "Prononcez ces mots." } } }')
        (self.root / "src/mod.pdx").write_text(source, encoding="utf-8")
        plain = self.root / "events/local.txt"
        plain.write_text('country_event = { id = echo.3 desc = "🌍" title = "echo.2.reply" }', encoding="utf-8")
        def translation(name, text):
            path = self.root / "localisation" / name
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text("\ufeff" + text, encoding="utf-8")
            return path

        translation("test_l_german.yml", 'l_german:\n echo.2.reply:0 "Antwort"')
        translation("test_l_english.yml", 'l_english:\n echo.2.reply:0 "Say the words."')
        translation("test_l_french.yml", 'l_french:\n echo.2.reply:0 "Conflit"')
        translation("test_l_spanish.yml", 'l_polish:\n echo.2.reply:0 "Wrong"\nl_spanish:\n echo.2.reply:0 "Broken\n valid:0 "Next"')
        markup = r"§YÉchos 🌍§!\n[Root.GetName]"
        loc = translation("replace/test_l_english.yml", f'l_english:\n echo.2.reply:0 "{markup}"\n other:0 "🌍 $echo.2.reply$"')
        for encoding in ("utf-8", "utf-16"):
            self.start_live(encoding, definitions=True)
            visible = loc.read_text(encoding="utf-8-sig")
            self.send({"method": "textDocument/didOpen", "params": {"textDocument": {
                "uri": loc.as_uri(), "version": 1, "languageId": "yaml", "text": visible,
            }}})
            for version, text in enumerate([markup, "Edited", markup], 1):
                if version > 1:
                    self.send({"method": "textDocument/didChange", "params": {
                        "textDocument": {"uri": loc.as_uri(), "version": version},
                        "contentChanges": [{"text": visible.replace(markup, text)}],
                    }})
                expected = f"echo.2.reply (localization key)\nl_english (replacement): {text}\nl_german (ordinary): Antwort"
                for path in (plain, self.entry, loc):
                    self.assertEqual(self.hover(path, "echo.2.reply", encoding, visible.replace(markup, text) if path == loc else None), expected)
            self.assertIsNone(self.hover(self.entry, "echo.2.reply", encoding, source.split(' desc')[0]))
            self.assertEqual(self.hover(self.entry, "echo.2.reply", encoding, source.split(' option')[0]), expected)
            self.assertIn("Next", self.hover(self.root / "localisation/test_l_spanish.yml", "valid", encoding))

    def completion(self, path, pos, after=None):
        return self.request("textDocument/completion", {
            "textDocument": {"uri": path.as_uri()}, "position": pos,
        }, after)

    def definition(self, path, pos, after=None):
        return self.request("textDocument/definition", {
            "textDocument": {"uri": path.as_uri()}, "position": pos,
        }, after)

    def references(self, path, pos, include=False, after=None):
        return self.request("textDocument/references", {
            "textDocument": {"uri": path.as_uri()}, "position": pos,
            "context": {"includeDeclaration": include},
        }, after)

    def outline(self, path):
        return self.request("textDocument/documentSymbol", {"textDocument": {"uri": path.as_uri()}})["result"]

    def search(self, query):
        return self.request("workspace/symbol", {"query": query})["result"]

    def request(self, method, params, after=None):
        self.send({"method": method, "id": 45, "params": params})
        if after:
            self.send(after)
        while (event := receive(self.live)).get("id") != 45:
            self.handle_registration(event)
        return event

    def test_image_documentation(self):
        source = 'country_event = { id = test.1 title = "🌍" picture = GFX_test }'
        entry = self.root / "src/mod.pdx"
        entry.write_text(source, encoding="utf-8")
        sprite = self.root / "interface/probe.gfx"
        sprite.parent.mkdir()
        sprite.write_text("spriteTypes = { spriteType = { name = GFX_test texturefile = gfx/first.dds } }")
        (self.root / "gfx").mkdir()
        first = self.root / "gfx/first.dds"
        second = self.root / "gfx/second.dds"
        for file in (first, second):
            file.write_bytes(b"decoded by editor")
        data = source.encode()
        offset = data.index(b"GFX_test")
        start = position(data, offset, "utf-16")
        span = {"start": start, "end": position(data, offset + len("GFX_test"), "utf-16")}

        def suggestion():
            items = self.completion(entry, position(data, offset + 4, "utf-16"))["result"]
            return next(row for row in items if row["label"] == "GFX_test")

        self.start_live(static=True)
        plain = suggestion()
        self.assertNotIn("data", plain)
        self.start_live(static=True, documentation=True)
        item = suggestion()
        self.assertEqual(item["textEdit"], plain["textEdit"])
        image = item["data"]["pdxtraImage"]
        self.assertEqual(image["sprite"], "GFX_test")
        self.assertNotIn("uri", image)

        def documentation(pos):
            return self.request("pdxtra/documentation", {
                "textDocument": {"uri": entry.as_uri()}, "position": pos,
            })["result"]

        def preview():
            return self.request("pdxtra/completionDocumentation", image)["result"]

        def expect_image(texture):
            parts = [{"image": {"path": "gfx/" + texture.name, "uri": texture.as_uri()}}]
            self.assertEqual(documentation(start), {"range": span, "parts": parts})
            self.assertEqual(preview(), {"parts": parts})

        self.send({"method": "textDocument/didOpen", "params": {"textDocument": {
            "uri": sprite.as_uri(), "languageId": "gfx", "version": 1, "text": sprite.read_text(),
        }}})
        expect_image(first)
        self.send({"method": "textDocument/didChange", "params": {
            "textDocument": {"uri": sprite.as_uri(), "version": 2},
            "contentChanges": [{"text": sprite.read_text().replace("first", "second")}]}})
        expect_image(second)
        self.assertIsNone(self.hover(entry, "GFX_test"))
        self.assertIsNone(documentation({"line": 0, "character": source.index(" = ")}))
        text = self.hover(entry, "picture")
        self.assertTrue(text)
        self.assertEqual(documentation(position(data, data.index(b"picture"), "utf-16"))["parts"], [{"text": text}])
        second.unlink()
        self.assertIsNone(preview())
        self.assertIsNone(documentation(start))
        if os.name != "nt":
            outside = self.root.parent / "private.dds"
            outside.write_bytes(b"outside")
            second.symlink_to(outside)
            self.assertIsNone(preview())
            self.assertIsNone(documentation(start))

    def test_completion_declarations(self):
        for snippets in (False, True):
            self.start_live(definitions=True, snippets=snippets)
            source = "scripted_tr\ntech_a: te\ntech_b: te = {}\ntech_c:"
            self.send({"method": "textDocument/didOpen", "params": {"textDocument": {
                "uri": self.entry.as_uri(), "version": 1, "languageId": "pdxtra", "text": source,
            }}})

            def suggestion(line, column, label):
                results = self.completion(self.entry, dict(line=line, character=column))["result"]
                return next(item for item in results if item["label"] == label)

            trigger = suggestion(0, 11, "scripted_trigger")
            self.assertEqual(trigger.get("insertTextFormat", 1), 2 if snippets else 1)
            self.assertEqual(trigger["textEdit"]["newText"], "scripted_trigger" +
                             (" ${1:name}($2) {\n\t$0\n}" if snippets else ""))
            suffix = " = {\n\t$0\n}" if snippets else ""
            self.assertEqual(suggestion(1, 10, "technology")["textEdit"]["newText"], "technology" + suffix)
            self.assertEqual(suggestion(2, 10, "technology")["textEdit"]["newText"], "technology")
            edit = suggestion(3, 7, "technology")["textEdit"]
            self.assertEqual(edit["newText"], " technology" + suffix)
            self.assertEqual(edit["range"]["start"], dict(line=3, character=7))

    def test_completion_edits_and_navigation(self):
        path = self.root / "common/technology/test.txt"
        path.parent.mkdir(parents=True)
        path.write_text("tech_space_science_1 = {}\nunfinished = { area = ")
        source = ('building_capital: building = {}\n'
                  'tech_probe: technology = { name = "Échos 🌍" area = phy tier = 2 prerequisites = { te } }\nnext: technology = { prerequisites = { tech_probe } }')
        (self.root / "src/mod.pdx").write_text(source, encoding="utf-8")
        for encoding in ("utf-16", "utf-8"):
            self.start_live(encoding, definitions=True)
            def pos(text, part, delta=0):
                data = text.encode()
                return position(data, data.index(part.encode()) + delta, encoding)

            def areas(items):
                self.assertCountEqual([i["label"] for i in items], ["engineering", "society", "physics"])
                return next(i["textEdit"] for i in items if i["label"] == "physics")

            areas(self.completion(path, dict(line=1, character=len("unfinished = { area = ")))["result"])
            edit = areas(self.completion(self.entry, pos(source, "phy", 2))["result"])
            self.assertEqual(edit, {"newText": "physics", "range": {
                "start": pos(source, "phy"), "end": pos(source, "phy", 3),
            }})
            text = source.replace("phy", edit["newText"])
            self.send({"method": "textDocument/didOpen", "params": {"textDocument": {
                "uri": self.entry.as_uri(), "version": 1, "languageId": "pdxtra", "text": text,
            }}})
            location = self.search("tech_probe")[0]["location"]
            self.assertEqual(location["range"], self.outline(self.entry)[1]["selectionRange"])
            self.assertEqual(location["range"]["start"], pos(text, "tech_probe"))
            self.assertEqual(self.definition(self.entry, pos(text, "tech_probe }"))["result"], [location])
            offers = self.completion(self.entry, pos(text, "te }", 2))["result"]
            techs = [i["label"] for i in offers if i["detail"] == "technology"]
            self.assertCountEqual(techs, ["tech_space_science_1", "tech_probe", "next", "unfinished"])
            self.assertNotIn("building_capital", [i["label"] for i in offers])

    def test_editor_projects(self):
        for mixed in (True, False):
            for encoding in ("utf-8", "utf-16"):
                with self.subTest(mixed=mixed, encoding=encoding):
                    self.use_project(self.game.parent / ("mixed" if mixed else "descriptor"))
                    editor_project.prepare(self.root, mixed)
                    self.editor_answers(mixed, encoding)

    def editor_answers(self, mixed, encoding):
        """Check exact answers, then return the ones both editor APIs can compare."""
        tech = self.root / ("src/resonance/technologies.pdx" if mixed else "common/technology/technologies.txt")
        caller = self.root / ("src/resonance/events.pdx" if mixed else "events/caller.txt")
        event = self.root / "events/legacy.txt"
        self.start_live(encoding, definitions=True, hints=True, tokens=True)
        self.assertFalse(self.status["reduced"])
        self.assertFalse(any(self.reports.values()), self.reports)
        for path in (tech, caller, event):
            for method in ("definition", "references", "documentSymbol", "completion", "hover",
                           "semanticTokens", "inlayHint", "rename"):
                self.assertIn(("textDocument/" + method, path.as_posix()), self.selectors.values())
            self.send({"method": "textDocument/didOpen", "params": {"textDocument": {
                "uri": path.as_uri(), "languageId": "pdxtra", "version": 1, "text": path.read_bytes().decode()}}})

        answers = self.editor_navigation(tech, caller, event, encoding)
        answers.update(self.editor_scopes(caller, mixed, encoding))
        return answers

    def editor_change(self, path, version, text):
        self.send({"method": "textDocument/didChange", "params": {
            "textDocument": {"uri": path.as_uri(), "version": version}, "contentChanges": [{"text": text}]}})

    def editor_navigation(self, tech, caller, event, encoding):
        def location(path, name):
            data = path.read_bytes()
            start = data.index(name.encode())
            return {"uri": path.as_uri(), "range": {"start": position(data, start, encoding),
                    "end": position(data, start + len(name), encoding)}}

        answers = {}
        for source, name, target in [(event, "tech_resonance", tech), (caller, "legacy.1", event)]:
            use = location(source, name)
            declaration = location(target, name)
            start = declaration["range"]["start"]
            self.assertEqual(self.definition(source, use["range"]["start"])["result"], [declaration])
            self.assertEqual(self.references(target, start)["result"], [use])
            self.assertIn(declaration, [s["location"] for s in self.search(name)])
            self.assertIn((name, declaration["range"]), [(s["name"], s["selectionRange"]) for s in self.outline(target)])
            answers[name] = [target.relative_to(self.root).as_posix(), start["line"], start["character"]]

        original = tech.read_bytes().decode()
        use = location(event, "tech_resonance")["range"]["start"]
        self.editor_change(tech, 2, original.replace("tech_resonance", "tech_changed"))
        self.assertEqual(self.definition(event, use)["result"], [])
        self.assertFalse(any(s["containerName"] == "technology" for s in self.search("tech_resonance")))
        self.editor_change(tech, 3, original)
        self.assertEqual(self.definition(event, use)["result"], [location(tech, "tech_resonance")])

        for path in (event, caller):
            self.assertIn("Échos 🌍", self.hover(path, "title_key", encoding))
        trigger = location(event, "has_technology")["range"]["start"]
        conditions = sorted(item["label"] for item in self.completion(event, trigger)["result"])
        self.assertIn("has_technology", conditions)
        self.assertNotIn("set_country_flag", conditions)
        answers["legacy/trigger"] = conditions

        return answers

    def editor_scopes(self, caller, mixed, encoding):
        answers = {}
        for version, scope in enumerate(["colony", "country"], 1):
            text = caller.read_bytes().decode()
            if version == 2:
                text = (self.root.parent / "changed.txt").read_bytes().decode()
                self.editor_change(caller, version, text)
            self.assertIn("Current scope: " + scope, self.hover(caller, "owner", encoding, text))
            tokens = self.tokens(caller, text, encoding)
            self.assertIn(("legacy.1", "type", 0), tokens)
            title = "title_key" if version == 1 else "tech_resonance_desc"
            self.assertIn((title, "enumMember", 0), tokens)
            labels = [hint["label"] for hint in self.hints(caller, text, encoding)]
            expected = [scope, "country"]
            if mixed:
                current = "system" if version == 1 else "country"
                expected.extend([current, "country"] * 2)
            self.assertEqual(labels, expected)
            answers[scope] = labels
            if not mixed:
                continue
            data = text.encode()
            self.assertIn("Current scope: " + current, self.hover(caller, "save_event_target_as", encoding, text))
            for key, other, country in [("save_event_target_as", "is_inside_nebula", "set_country_flag"),
                                        ("is_inside_nebula", "save_event_target_as", "echo_can_listen")]:
                pos = position(data, data.index(key.encode()), encoding)
                items = self.completion(caller, pos)["result"]
                offers = sorted(item["label"] for item in items)
                self.assertNotIn(other, offers)
                if version == 1:
                    self.assertIn(key, offers)
                    for forbidden in {"set_country_flag", country}:
                        self.assertNotIn(forbidden, offers)
                else:
                    self.assertIn(country, offers)
                answers[current + "/" + key] = offers
        return answers

    def test_completion_in_ship_event(self):
        source = Path(__file__).with_name("echo.pdx").read_text()
        (self.root / "src/mod.pdx").write_text(source)
        self.start_live()

        def labels(text, key):
            data = text.encode()
            pos = position(data, data.index(key.encode()), "utf-16")
            return {item["label"] for item in self.completion(self.entry, pos)["result"]}

        trigger = labels(source, "is_inside_nebula")
        self.assertIn("is_inside_nebula", trigger)
        self.assertTrue(trigger.isdisjoint({"save_event_target_as", "set_country_flag", "echo_can_listen"}))
        effect = labels(source, "save_event_target_as")
        self.assertIn("save_event_target_as", effect)
        self.assertTrue(effect.isdisjoint({"set_country_flag", "is_inside_nebula"}))

        edited = source.replace("from = system", "from = country")
        self.send({"method": "textDocument/didOpen", "params": {"textDocument": {
            "uri": self.entry.as_uri(), "version": 1, "languageId": "pdxtra", "text": edited,
        }}})
        self.assertIn("set_country_flag", labels(edited, "save_event_target_as"))
        self.assertIn("echo_can_listen", labels(edited, "is_inside_nebula"))

    def test_completion_tracks_names_and_target_flow(self):
        source = """country_flag = heard
planet_flag = unrelated
scripted_trigger echo_can_listen<country>(FLAG: country_flag) { has_country_flag = $FLAG$ }
country_event = { id = test.1 title = title_key desc = "Free text $tit$"
    trigger = { echo_can_listen = { FLAG = he } }
    immediate = { save_event_target_as = useful country_event = { id = test.2 } } }
country_event = { id = test.2 trigger = { exists = event_target:use } }
country_event = { id = test.3 immediate = { save_event_target_as = other } }
"""
        (self.root / "src/mod.pdx").write_text(source)
        loc = self.root / "localisation/test_l_english.yml"
        loc.parent.mkdir()
        loc.write_text('\ufeffl_english:\n title_key:0 "Title"\n other:0 "$tit$"', encoding="utf-8")
        gfx = self.root / "interface/probe.gfx"
        gfx.parent.mkdir()
        gfx.write_text('spriteTypes = { spriteType = { name = "GFX_base" } spriteType = { name = "GFX_new" parent = "GFX_b" } }')
        self.start_live()

        def offers(part, path=None):
            path = path or self.entry
            data = path.read_bytes()
            pos = position(data, data.index(part.encode()) + len(part.encode()), "utf-16")
            return {i["label"]: i for i in self.completion(path, pos)["result"]}

        self.assertIn("echo_can_listen", offers("trigger = { echo"))
        self.assertEqual(set(offers("echo_can_listen = { F")), {"FLAG"})
        flags = offers("FLAG = he")
        self.assertIn("heard", flags)
        self.assertNotIn("unrelated", flags)
        self.assertEqual(set(offers("event_target:use")), {"event_target:useful"})
        self.assertIn("test.2", offers("country_event = { id = test.2"))
        self.assertIn("title_key", offers("title = t"))
        self.assertFalse(offers("Free text"))
        self.assertIn("title_key", offers("$tit"))
        edit = offers("$tit", loc)["title_key"]["textEdit"]
        self.assertEqual(edit["range"], {"start": dict(line=2, character=11), "end": dict(line=2, character=14)})
        self.assertIn("GFX_base", offers('parent = "GFX_b', gfx))
        self.send({"method": "textDocument/didOpen", "params": {"textDocument": {
            "uri": self.entry.as_uri(), "version": 1, "languageId": "pdxtra", "text": source,
        }}})
        for version, name, old in [(2, "other", "heard"), (3, "heard", "other")]:
            self.send({"method": "textDocument/didChange", "params": {
                "textDocument": {"uri": self.entry.as_uri(), "version": version},
                "contentChanges": [{"text": source.replace("heard", name)}],
            }})
            flags = offers("FLAG = he")
            self.assertIn(name, flags)
            self.assertNotIn(old, flags)

    def test_completion_changes_with_unsaved_rule_pin(self):
        store = self.root.parent / "store"
        self.env["PDX_RULES_DIR"] = str(store)
        for revision, field, limit in [("a", "old", 1), ("b", "new", 2)]:
            config = store / (revision * 40) / "config/test.cwt"
            config.parent.mkdir(parents=True)
            config.write_text(f"""
types = {{ type[test] = {{ path = game/common/test subtype[rare] = {{ rare = yes }} }} }}
shared = {{ inherited_{field} = bool }}
## inject = test.cwt@shared/*
test = {{
    rare = bool
    subtype[rare] = {{ rare_{field} = bool }}
    ### This is the {field} rule.
    ## cardinality = 0..{limit}
    repeat = bool
    alias_name[action] = alias_match_left[action]
}}
alias[action:alias_{field}] = {field}
""")
        manifest = self.root / "pdx.toml"
        first = '[rules]\nrevision = "' + 'a' * 40 + '"'
        manifest.write_text(first)
        source = "a: test = { rare = yes repeat = no  }"
        (self.root / "src/mod.pdx").write_text(source)
        self.start_live()

        def fields():
            result = self.completion(self.entry, dict(line=0, character=len(source)-2))["result"]
            return {i["label"] for i in result}

        self.assertIn("This is the old rule.", self.hover(self.entry, "repeat"))
        self.assertEqual(fields(), {"inherited_old", "rare_old", "alias_old"})
        self.send({"method": "textDocument/didOpen", "params": {"textDocument": {
            "uri": manifest.as_uri(), "version": 1, "languageId": "toml", "text": first.replace('a'*40, 'b'*40),
        }}})
        self.assertIn("This is the new rule.", self.hover(self.entry, "repeat"))
        self.assertEqual(fields(), {"inherited_new", "rare_new", "alias_new", "repeat"})

    def test_symbol_kinds_duplicates_and_origins(self):
        source = """country_flag = surveyed
planet_flag = surveyed
country_flag = surveyed
country_event = { id = probe.1 title = "Hello" trigger = { has_country_flag = surveyed }
    immediate = { set_country_flag = surveyed } }
event_target = { name = signal_world scope = planet }
@cost = 2000
"""
        (self.root / "src/mod.pdx").write_text(source)
        translation = self.root / "localisation/probe_l_english.yml"
        translation.parent.mkdir()
        translation.write_text('\ufeffl_english:\n key:0 "$probe.1.name$"\n', encoding="utf-8")
        caller = self.root / "common/technology/test.txt"
        inline = self.root / "common/inline_scripts/jobs/researcher_add.txt"
        caller.parent.mkdir(parents=True)
        inline.parent.mkdir(parents=True)
        caller.write_text('inline_script = { script = jobs/researcher_add FIELDS = "area = physics tier = 1" }')
        script = "[[FIELDS] tech_present = { $FIELDS$ } ] [[!FIELDS] tech_absent = {} ]"
        inline.write_text(script)
        self.start_live(definitions=True)

        flags = self.search("SURVEY")
        self.assertEqual([s["containerName"] for s in flags], ["country_flag", "planet_flag", "country_flag"])
        self.assertEqual([s["location"]["range"]["start"]["line"] for s in flags], [0, 1, 2])
        outline = self.outline(self.entry)
        self.assertEqual([s["name"] for s in outline], ["surveyed"] * 3 + ["probe.1", "probe.1.name", "signal_world", "@cost"])
        self.assertEqual(outline[0]["detail"], "country_flag")
        self.assertEqual(outline[0]["range"]["start"], dict(line=0, character=0))
        self.assertEqual(outline[0]["selectionRange"], flags[0]["location"]["range"])
        generated, = self.search("probe.1.name")
        self.assertEqual(generated["location"], dict(uri=self.entry.as_uri(), range=outline[4]["selectionRange"]))
        self.assertEqual(outline[4]["selectionRange"]["start"]["character"], source.splitlines()[3].index('"Hello"'))
        self.assertEqual(outline[4]["range"]["start"]["character"], source.splitlines()[3].index("title"))
        key, = self.search("key")
        self.assertIn("l_english", key["containerName"])
        self.assertEqual(key["location"]["uri"], translation.as_uri())
        self.assertEqual(key["location"]["range"]["start"], dict(line=1, character=1))
        tech, = self.search("tech_")
        self.assertEqual(tech["name"], "tech_present")
        self.assertEqual(tech["location"]["uri"], inline.as_uri())
        self.assertEqual(tech["location"]["range"]["start"], dict(line=0, character=script.index("tech_present")))
        self.assertEqual(self.outline(caller), [])
        self.assertEqual([s["name"] for s in self.outline(inline)], ["tech_present"])
        self.assertEqual(self.request("workspace/symbol", {"query": 123})["error"]["code"], -32602)
        self.assertEqual(self.request("textDocument/documentSymbol", {})["error"]["code"], -32602)
        self.assertEqual(self.search("missing"), [])

    def test_external_inline_symbols_require_a_project_name(self):
        self.game.mkdir()
        (self.game / "launcher-settings.json").write_text('{"version":"Test v4.6.2 (0abc)"}')
        template = self.game / "common/inline_scripts/definitions.txt"
        template.parent.mkdir(parents=True)
        template.write_text("tech_external = {} $NAME$ = {}")
        caller = self.root / "common/technology/test.txt"
        caller.parent.mkdir(parents=True)
        call = "inline_script = { script = definitions NAME = tech_local }"
        caller.write_text(call)
        self.start_live()
        self.assertEqual(self.search("tech_external"), [])
        local, = self.outline(caller)
        self.assertEqual(local["name"], "tech_local")
        self.assertEqual(local["location"]["range"]["start"], dict(line=0, character=call.index("tech_local")))

    def test_scoped_setter_symbols(self):
        (self.root / "src/mod.pdx").write_text(
            "country_event = { id = probe.1 immediate = { set_saved_date = { key = seen } } }")
        self.start_live()
        self.assertCountEqual([s["containerName"] for s in self.search("seen")], ["country_flag", "variable"])

    def test_symbols_named_by_file(self):
        script = self.root / "common/diplomacy_economy/terms.txt"
        script.parent.mkdir(parents=True)
        script.write_text("once = {}")
        self.start_live(definitions=True)
        symbol, = self.outline(script)
        self.assertEqual(symbol["name"], "terms")
        self.assertEqual(symbol["detail"], "diplomacy_economy")
        self.assertEqual(symbol["range"]["end"], dict(line=0, character=9))
        self.assertEqual(symbol["selectionRange"]["start"], dict(line=0, character=0))

    def test_unsaved_module_symbols_match_fresh_project(self):
        entry = self.root / "src/mod.pdx"
        module = self.root / "src/probe.pdx"
        entry.write_text("module = probe")
        module.write_text("tech_old: technology = {}")
        self.start_live()
        for path in (entry, module):
            self.send({"method": "textDocument/didOpen", "params": {"textDocument": {
                "uri": path.as_uri(), "languageId": "pdx", "version": 1, "text": path.read_text(),
            }}})
        self.assertEqual([s["name"] for s in self.search("")], ["tech_old"])
        draft = "\ntech_new: technology = {}"
        for path, version, text, connected in [
            (module, 2, draft, True), (entry, 2, "", False), (entry, 3, "module = probe", True)
        ]:
            self.send({"method": "textDocument/didChange", "params": {
                "textDocument": {"uri": path.as_uri(), "version": version},
                "contentChanges": [{"text": text}],
            }})
            actual = self.search("")
            self.assertEqual([s["name"] for s in actual], ["tech_new"] if connected else [])
            self.assertEqual(self.outline(module), actual)
            saved = {p: p.read_bytes() for p in (entry, module)}
            try:
                module.write_text(draft)
                entry.write_text("module = probe" if connected else "")
                fresh = session(self.env, self.init + [
                    {"method": "workspace/symbol", "params": {"query": ""}, "id": 45},
                    {"method": "shutdown", "id": 2}, {"method": "exit"},
                ], wait_for=45)
                self.assertEqual(actual, next(e["result"] for e in fresh if e.get("id") == 45))
            finally:
                for p, data in saved.items():
                    p.write_bytes(data)

    def rename_project(self, **options):
        self.game.mkdir()
        (self.game / "launcher-settings.json").write_text('{"version":"Test v4.6.2 (0abc)"}')
        (self.root / "events/broken.txt").unlink()
        (self.root / "src/mod.pdx").write_text("country_flag = surveyed\nplanet_flag = surveyed\n# surveyed")
        path = self.root / "events/use.txt"
        path.write_text("country_event = { id = test.1 immediate = { set_country_flag = surveyed } }")
        self.start_live(**options)
        return path

    def test_rename_current_project_only(self):
        path = self.rename_project(definitions=True)
        original = path.read_text()
        source = self.entry.read_text()
        event = original.replace("immediate", "trigger = { has_country_flag = surveyed } immediate")
        self.step("textDocument/didOpen", {"textDocument": dict(
            uri=path.as_uri(), version=8, languageId="plaintext", text=event,
        )}, (path, event))
        self.assertIn(("textDocument/rename", path.as_posix()), self.selectors.values())
        cursor = {"textDocument": {"uri": self.entry.as_uri()}, "position": dict(line=0, character=16)}
        prepare = "textDocument/prepareRename"
        execute = "textDocument/rename"
        rename = dict(cursor, newName="explored")

        def span(start):
            return {"start": dict(line=0, character=start), "end": dict(line=0, character=start+8)}

        def change(file, version, starts):
            return {"textDocument": dict(uri=file.as_uri(), version=version),
                    "edits": [dict(range=span(start), newText="explored") for start in starts]}

        expected = [change(self.entry, None, [15]), change(path, 8, [event.index("surveyed"), event.rindex("surveyed")])]
        self.assertCountEqual(self.request(execute, rename)["result"]["documentChanges"], expected)
        self.assertEqual(self.request(prepare, cursor)["result"], span(15))
        use = dict(textDocument=dict(uri=path.as_uri()), position=span(event.index("surveyed"))["start"])
        self.assertCountEqual(self.request(execute, dict(use, newName="explored"))["result"]["documentChanges"], expected)
        for params in [dict(cursor, newName="bad id"), dict(rename, textDocument=dict(uri=(self.root/"out/copy.pdx").as_uri()))]:
            self.assertTrue(self.request(execute, params)["error"]["message"])
        cancel = {"method": "$/cancelRequest", "params": {"id": 45}}
        self.assertEqual(self.request(prepare, cursor, cancel)["error"]["code"], -32800)
        bad = event + "\ncountry_event = { id = test.2 immediate = { inline_script = missing } }"
        update = {"method": "textDocument/didChange", "params": {
            "textDocument": {"uri": path.as_uri(), "version": 9}, "contentChanges": [{"text": bad}]}}
        self.assertEqual(self.request(execute, rename, update)["error"]["code"], -32801)
        for method, params in [(prepare, cursor), (execute, rename)]:
            error = self.request(method, params)
            self.assertNotIn("result", error)
            self.assertIn("inline", error["error"]["message"])
        self.assertEqual(path.read_text(), original)
        self.assertEqual(self.entry.read_text(), source)

    def test_rename_rechecks_permissions_and_providers(self):
        path = self.rename_project(static=True)
        cursor = {"textDocument": dict(uri=self.entry.as_uri()), "position": dict(line=0, character=16)}
        rename = dict(cursor, newName="explored")
        self.assertIn("result", self.request("textDocument/prepareRename", cursor))
        path.chmod(0o444)
        try:
            self.assertIn("writable", self.request("textDocument/rename", rename)["error"]["message"])
        finally:
            path.chmod(0o644)
        external = self.game / "events/test.txt"
        external.parent.mkdir()
        external.write_text("country_event = { id = game.1 immediate = { set_country_flag = explored } }")
        self.assertIn("providers", self.request("textDocument/rename", rename)["error"]["message"])
        self.assertIn("surveyed", path.read_text())

    def test_rename_rejects_unobserved_version(self):
        path = self.rename_project()
        self.step("textDocument/didOpen", {"textDocument": dict(
            uri=path.as_uri(), version=8, languageId="plaintext", text=path.read_text(),
        )})
        self.send({"method": "textDocument/didChange", "params": {
            "textDocument": {"uri": path.as_uri(), "version": 8}, "contentChanges": [{"text": ""}]}})
        cursor = {"textDocument": dict(uri=self.entry.as_uri()), "position": dict(line=0, character=16)}
        self.assertIn("synchronization", self.request("textDocument/prepareRename", cursor)["error"]["message"])

    def test_rename_requires_plain_sync(self):
        self.rename_project(plain=False)
        cursor = {"textDocument": dict(uri=self.entry.as_uri()), "position": dict(line=0, character=16)}
        self.assertIn("synchronize", self.request("textDocument/prepareRename", cursor)["error"]["message"])

    def test_references_across_unsaved_project_files(self):
        entry = self.root / "src/mod.pdx"
        plain = self.root / "events/legacy.txt"
        name = "echo_heard"
        event = """country_event = { id = echo.1
    trigger = { has_country_flag = echo_heard }
    immediate = { set_country_flag = echo_heard }
}"""
        source = """country_flag = echo_heard
planet_flag = echo_heard
planet_event = { id = echo.2 trigger = { has_planet_flag = echo_heard } }
# echo_heard
country_event = { id = echo.3 title = "echo_heard" }
""" + event.replace("echo.1", "echo.4")
        entry.write_text(source)
        plain.write_text(event)
        self.start_live(definitions=True)
        broken = (self.root / "events/broken.txt").as_uri()
        errors = self.reports[broken]
        self.assertTrue(errors)

        def hit(path, text, line):
            start = text.splitlines()[line].index(name)
            return {"uri": path.as_uri(), "range": {
                "start": dict(line=line, character=start),
                "end": dict(line=line, character=start + len(name)),
            }}

        declaration = hit(entry, source, 0)
        local = [hit(entry, source, line) for line in (6, 7)]
        uses = [hit(plain, event, line) for line in (1, 2)] + local
        for site in [declaration, *uses]:
            path = entry if site["uri"] == entry.as_uri() else plain
            for include in (False, True):
                result = self.references(path, site["range"]["start"], include)["result"]
                self.assertCountEqual(result, uses + ([declaration] if include else []))
        for line in (3, 4):
            self.assertEqual(self.references(entry, hit(entry, source, line)["range"]["start"])["result"], [])
        cursor = declaration["range"]["start"]
        self.assertEqual(self.request("textDocument/references", {
            "textDocument": {"uri": entry.as_uri()}, "position": cursor,
        })["error"]["code"], -32602)
        doc = dict(uri=plain.as_uri(), languageId="plaintext", version=1, text=event)
        self.step("textDocument/didOpen", {"textDocument": doc})
        added = event.replace("trigger = {", "trigger = { has_country_flag = echo_heard")
        for version, (text, count) in enumerate([(added, 5), ("", 2), (event, 4)], 2):
            self.step("textDocument/didChange", {
                "textDocument": {"uri": plain.as_uri(), "version": version},
                "contentChanges": [{"text": text}],
            }, (plain, text))
            actual = self.references(entry, cursor)["result"]
            self.assertEqual(len(actual), count)
            self.assertEqual(self.reports[broken], errors)
            try:
                plain.write_text(text)
                fresh = session(self.env, self.init + [
                    {"method": "textDocument/references", "id": 45, "params": {
                        "textDocument": {"uri": entry.as_uri()}, "position": cursor,
                        "context": {"includeDeclaration": False},
                    }},
                    {"method": "shutdown", "id": 2}, {"method": "exit"},
                ], wait_for=45)
                self.assertEqual(actual, next(e["result"] for e in fresh if e.get("id") == 45))
            finally:
                plain.write_text(event)

    def test_definition_links(self):
        event = self.root / "events/legacy.txt"
        text = "country_event = { id = legacy.1 }"
        caller = 'country_event = { id = probe.1 title = "🌍" immediate = { country_event = { id = legacy.1 } } }'
        event.write_text(text)
        (self.root / "src/mod.pdx").write_text(caller, encoding="utf-8")
        for encoding in ("utf-8", "utf-16"):
            self.start_live(encoding, definitions=True, links=True)

            def span(source):
                data = source.encode()
                start = data.index(b"legacy.1")
                return {"start": position(data, start, encoding),
                        "end": position(data, start + len(b"legacy.1"), encoding)}

            cursor = position(caller.encode(), caller.encode().index(b".1 }"), encoding)
            ranges = self.request("pdxtra/referenceRanges", {"uri": self.entry.as_uri()})["result"]
            self.assertIn(span(caller), ranges)
            self.assertEqual(self.request("pdxtra/referenceRanges", {"uri": event.as_uri()})["result"], [])
            self.assertEqual(self.definition(self.entry, cursor)["result"], [{
                "originSelectionRange": span(caller), "targetUri": event.as_uri(),
                "targetRange": span(text), "targetSelectionRange": span(text),
            }])

    def test_definitions_utf8(self):
        self.check_definitions("utf-8")

    def test_reference_ranges_follow_unsaved_sources(self):
        name = "tech_signal"
        event = self.root / "events/legacy.txt"
        event.write_text("country_event = { id = test.1 trigger = { has_technology = tech_signal } }")
        source = 'tech_signal: technology = {}\nprobe: scripted_trigger = { has_technology = tech_signal }'
        (self.root / "src/mod.pdx").write_text(source)
        self.start_live(plain=False, definitions=True, links=True)

        def ranges(path):
            return self.request("pdxtra/referenceRanges", {"uri": path.as_uri()})["result"]

        self.assertEqual(ranges(event), [])
        self.assertEqual(ranges(self.root / "../outside.pdx"), [])
        self.send({"method": "textDocument/didOpen", "params": {"textDocument": {
            "uri": self.entry.as_uri(), "version": 1, "languageId": "pdxtra", "text": source,
        }}})
        for version, text in enumerate([source, "# unsaved 🌍\n" + source, "# tech_signal"], 1):
            if version > 1:
                self.send({"method": "textDocument/didChange", "params": {
                    "textDocument": {"uri": self.entry.as_uri(), "version": version},
                    "contentChanges": [{"text": text}],
                }})
            if "has_technology" not in text:
                self.assertEqual(ranges(self.entry), [])
                continue
            data = text.encode()
            start = data.rindex(name.encode())
            expected = {"start": position(data, start, "utf-16"),
                        "end": position(data, start + len(name), "utf-16")}
            self.assertEqual(ranges(self.entry), [expected])
            link, = self.definition(self.entry, expected["start"])["result"]
            self.assertEqual(link["originSelectionRange"], expected)

    def test_definitions_utf16(self):
        self.check_definitions("utf-16")

    def check_definitions(self, encoding):
        root = self.root.parent / "alias"
        if os.name == "nt":
            root = self.root
        else:
            root.symlink_to(self.root, target_is_directory=True)
        module = root / "src/resonance"
        module.mkdir()
        (root / "src/mod.pdx").write_text("module = resonance")
        (root / "src/resonance.pdx").write_text("module = events\nmodule = technologies")
        tech = module / "technologies.pdx"
        caller = module / "events.pdx"
        legacy = root / "events/legacy.txt"
        name = "tech_resonance"
        source = "# é\r\ntech_resonance: technology = {}"
        event = 'country_event = { id = legacy.1 title = "é🌍" trigger = { has_technology = tech_resonance } } # tech_resonance'
        call = "country_event = { id = probe.1 immediate = { country_event = { id = legacy.1 } } }"
        for path, text in [(tech, source), (caller, call), (legacy, event)]:
            path.write_bytes(text.encode())
        gfx = root / "interface/pictures.gfx"
        gfx.parent.mkdir()
        sprites = 'spriteTypes = { spriteType = { name = "GFX_base" } spriteType = { name = "GFX_new" parent = "GFX_base" } }'
        gfx.write_text(sprites)
        self.start_live(encoding, root)

        def pos(text, token, shift=0):
            return position(text.encode(), text.encode().index(token.encode()) + shift, encoding)

        def location(path, text, token):
            return [{"uri": path.as_uri(), "range": {
                "start": pos(text, token), "end": pos(text, token, len(token.encode())),
            }}]

        for path, text, token in [(tech, source, name), (legacy, event, "legacy.1"), (gfx, sprites, "GFX_base")]:
            result, = self.search(token)
            self.assertEqual([result["location"]], location(path, text, token))
        self.assertEqual([s["name"] for s in self.outline(caller)], ["probe.1"])

        cursor = pos(event, name)
        self.assertEqual(self.references(tech, pos(source, name))["result"], location(legacy, event, name))
        self.assertEqual(self.definition(legacy, cursor)["result"], location(tech, source, name))
        self.assertEqual(self.definition(caller, pos(call, "legacy.1"))["result"],
                         location(legacy, event, "legacy.1"))
        self.assertEqual(self.definition(gfx, pos(sprites, 'parent = "', 10))["result"],
                         location(gfx, sprites, "GFX_base"))
        for invalid in [dict(line=20, character=0), dict(line=0, character=-1),
                        dict(line=0, character=pos(event, "🌍")["character"] + 1)]:
            self.assertEqual(self.definition(legacy, invalid)["error"]["code"], -32602)
            self.assertEqual(self.references(legacy, invalid)["error"]["code"], -32602)
        self.assertFalse(self.definition(legacy, pos(event, "# tech", 2))["result"])

        def change(path, version, text):
            return {"method": "textDocument/didChange", "params": {
                "textDocument": {"uri": path.as_uri(), "version": version},
                "contentChanges": [{"text": text}],
            }}

        for path, text in [(tech, source), (legacy, event)]:
            self.send({"method": "textDocument/didOpen", "params": {"textDocument": {
                "uri": path.as_uri(), "languageId": "stellaris", "version": 1, "text": text,
            }}})
        cancel = {"method": "$/cancelRequest", "params": {"id": 45}}
        self.assertEqual(self.completion(legacy, cursor, cancel)["error"]["code"], -32800)
        self.assertEqual(self.references(legacy, cursor, after=cancel)["error"]["code"], -32800)
        self.assertEqual(self.definition(legacy, cursor, cancel)["error"]["code"], -32800)
        watch = {"method": "workspace/didChangeWatchedFiles", "params": {
            "changes": [{"uri": (root / "README.md").as_uri(), "type": 2}],
        }}
        self.assertEqual(self.definition(legacy, cursor, watch)["result"], location(tech, source, name))
        self.assertEqual(self.references(legacy, cursor, after=change(legacy, 2, event))["error"]["code"], -32801)
        renamed = "\n" + source.replace(name, "tech_new")
        self.assertEqual(self.definition(legacy, cursor, change(tech, 2, renamed))["error"]["code"], -32801)
        self.assertFalse(self.definition(legacy, cursor)["result"])
        self.send(change(legacy, 3, event.replace(name, "tech_new")))
        self.assertEqual(self.definition(legacy, cursor)["result"], location(tech, renamed, "tech_new"))
        self.send(change(legacy, 4, event))
        self.send(change(tech, 3, source))
        self.assertEqual(self.definition(legacy, cursor)["result"], location(tech, source, name))
        for path in [legacy, tech]:
            self.send({"method": "textDocument/didClose", "params": {"textDocument": {"uri": path.as_uri()}}})
        self.assertEqual(self.definition(legacy, cursor)["result"], location(tech, source, name))

    def test_sync_before_failed_load(self):
        self.game.mkdir()
        (self.game / "launcher-settings.json").write_bytes(b"{")
        events = session(self.env, [
            {"method": "initialize", "id": 1, "params": {
                "rootUri": self.root.as_uri(),
                "capabilities": {"textDocument": {"synchronization": {"dynamicRegistration": True}}},
            }},
            {"method": "initialized", "params": {}},
            {"method": "shutdown", "id": 2},
            {"method": "exit"},
        ])
        error, = [e["params"] for e in events if e.get("method") == "window/showMessage"]
        self.assertIn("Invalid Stellaris settings", error["message"])
        patterns = [r["registerOptions"]["documentSelector"][0]["pattern"]
                    for e in events if e.get("method") == "client/registerCapability"
                    for r in e["params"]["registrations"] if r["method"] == "textDocument/didOpen"]
        self.assertCountEqual(patterns, [(self.root / path).as_posix()
                                        for path in ("pdx.toml", "src/mod.pdx")])

    def test_static_selection_waits_for_configured_entry(self):
        manifest = self.root / "pdx.toml"
        manifest.write_text('[project]\nentry = "features/story/start.pdx"')
        entry = self.root / "features/story/start.pdx"
        entry.parent.mkdir(parents=True)
        entry.write_text("")
        init, *events, _ = session(self.env, [
            {"method": "initialize", "id": 1, "params": {
                "rootUri": self.root.as_uri(), "capabilities": {},
                "initializationOptions": {"projectFiles": True, "referenceRanges": True, "plainGameFiles": False},
            }},
            {"method": "initialized", "params": {}},
            {"method": "shutdown", "id": 2}, {"method": "exit"},
        ])
        self.assertTrue(init["result"]["capabilities"]["experimental"]["projectFiles"])
        self.assertTrue(init["result"]["capabilities"]["experimental"]["referenceRanges"])
        snapshots = [set(map(Path, event["params"]["paths"])) for event in events
                     if event.get("method") == "pdxtra/projectFiles"]
        self.assertEqual(snapshots, [{manifest}, {manifest, entry}])

    def test_static_selection_tracks_project_changes(self):
        manifest = self.root / "pdx.toml"
        source = self.root / "events/broken.txt"
        (self.root / "credits.txt").write_text("credits")
        output = self.root / "out/events/sample.txt"
        output.parent.mkdir(parents=True)
        output.write_text("x = {")
        self.start_live(static=True)
        self.assertFalse(self.selectors)
        self.assertEqual(self.selected, {manifest, self.entry, source})
        self.assertFalse(self.status["rules"]["pinned"])
        self.assertEqual(len(self.status["rules"]["revision"]), 40)
        added = self.root / "events/added.txt"
        added.write_text("x = {}")
        self.step("workspace/didChangeWatchedFiles", {"changes": [{"uri": added.as_uri(), "type": 1}]})
        self.assertIn(added, self.selected)
        added.unlink()
        self.step("workspace/didChangeWatchedFiles", {"changes": [{"uri": added.as_uri(), "type": 3}]})
        self.assertNotIn(added, self.selected)
        text = '[project]\nexclude = ["events"]'
        doc = dict(uri=manifest.as_uri(), languageId="toml", version=1, text=text)
        self.step("textDocument/didOpen", {"textDocument": doc}, (manifest, text))
        self.assertEqual(self.selected, {manifest, self.entry})
        self.step("textDocument/didClose", {"textDocument": {"uri": manifest.as_uri()}})
        self.assertIn(source, self.selected)

    def test_output_and_excluded_files_stay_out_of_live_reports(self):
        (self.root / "pdx.toml").write_text('[project]\nout_dir = "events/dist"\nexclude = ["events/release"]')
        paths = [self.root / "out/events/legacy.txt", self.root / "events/release/legacy.txt",
                 self.root / "events/dist/legacy.txt"]
        for path in paths:
            path.parent.mkdir(parents=True)
            path.write_text("country_event = { id = excluded.1 } country_event = {")
        self.start_live(definitions=True)
        self.assertEqual(self.search("excluded.1"), [])
        for path in paths:
            self.assertNotIn(("textDocument/documentSymbol", path.as_posix()), self.selectors.values())
            self.assertEqual(self.outline(path), [])
            self.assertNotIn(("textDocument/didOpen", path.as_posix()), self.selectors.values())
            self.assertNotIn(("textDocument/definition", path.as_posix()), self.selectors.values())
            self.assertNotIn(("textDocument/references", path.as_posix()), self.selectors.values())
            self.assertIsNone(self.references(path, dict(line=0, character=0))["result"])
            self.assertIsNone(self.definition(path, dict(line=0, character=0))["result"])
            doc = dict(uri=path.as_uri(), languageId="plaintext", version=1, text="x =")
            self.step("textDocument/didOpen", {"textDocument": doc})
            self.assertNotIn(path.as_uri(), self.reports)

    def test_live_build_record_excludes_new_output(self):
        source = "country_flag = copied"
        (self.root / "src/mod.pdx").write_text(source)
        (self.root / "events/broken.txt").unlink()
        (self.root / "credits.txt").write_text("credits")
        self.start_live(definitions=True)
        subprocess.run([BIN / "pdx", "build", "--reduced", "--out", "events/release"],
                       cwd=self.root, env=self.env, check=True, capture_output=True)
        record, = (self.root / ".pdx/builds").glob("*.json")
        output = self.root / "events/release/broken.txt"
        output.write_text("country_event = { id = output.1 trigger = { has_country_flag = copied } } country_event = {")
        self.step("workspace/didChangeWatchedFiles", {
            "changes": [{"uri": path.as_uri(), "type": 1} for path in (output, record)],
        })
        self.assertEqual(self.search("output.1"), [])
        cursor = dict(line=0, character=source.index("copied"))
        self.assertEqual(self.references(self.entry, cursor)["result"], [])
        self.assertEqual(self.outline(output), [])
        self.assertNotIn(("textDocument/definition", output.as_posix()), self.selectors.values())
        self.assertNotIn(("textDocument/references", output.as_posix()), self.selectors.values())
        self.assertIsNone(self.references(output, dict(line=0, character=0))["result"])
        self.assertIsNone(self.definition(output, dict(line=0, character=0))["result"])
        self.assertNotIn(output.as_uri(), self.reports)
        self.assertNotIn(("textDocument/didOpen", output.as_posix()), self.selectors.values())

    def test_directory_only_watch_registers_new_localization_for_edits(self):
        self.start_live()
        path = self.root / "localisation/test_l_english.yml"
        path.parent.mkdir()
        saved = '\ufeffl_english:\n key:0 "Text"'
        path.write_bytes(saved.encode())
        self.step("workspace/didChangeWatchedFiles", {
            "changes": [{"uri": path.parent.as_uri(), "type": 1}],
        })
        self.assertIn(("textDocument/didOpen", path.as_posix()), self.selectors.values())
        overlay = saved[1:-1]
        doc = dict(uri=path.as_uri(), languageId="yaml", version=1, text=overlay)
        self.step("textDocument/didOpen", {"textDocument": doc}, (path, saved[:-1]))
        self.assertEqual([d["code"] for d in self.reports[path.as_uri()]],
                         ["malformed-localization-entry"])

    def fixes(self, path, diagnostic, only="quickfix", selection=None):
        return self.request("textDocument/codeAction", {
            "textDocument": {"uri": path.as_uri()},
            "range": selection or diagnostic["range"],
            "context": {"only": [only], "diagnostics": [diagnostic]},
        })["result"]

    def execute_fix(self, command, path, version, accept=True):
        self.send({"method": "workspace/executeCommand", "id": 44, "params": command})
        apply = receive(self.live)
        self.assertEqual(apply.get("method"), "workspace/applyEdit", apply)
        change, = apply["params"]["edit"]["documentChanges"]
        self.assertEqual(change["textDocument"], {"uri": path.as_uri(), "version": version})
        self.send({"id": apply["id"], "result": {"applied": accept}})
        self.assertEqual(receive(self.live)["result"], accept)
        edit, = change["edits"]
        return dict(range=edit["range"], text=edit["newText"])

    def test_localization_fix_requires_an_editable_project_document(self):
        local = self.root / "localisation/test_l_english.yml"
        others = [self.root / "settings.yml", self.root / "out/localisation/test_l_english.yml",
                  self.game / "localisation/test_l_english.yml"]
        text = 'l_english:\n key:0 "Text"'
        for path in [local, *others]:
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(text)
        self.start_live()
        missing, = self.reports[local.as_uri()]
        self.assertEqual(missing["code"], "missing-localization-bom")

        def open_and_check(path):
            doc = dict(uri=path.as_uri(), languageId="yaml", version=1, text=text)
            self.step("textDocument/didOpen", {"textDocument": doc})
            self.assertFalse(self.fixes(path, missing))

        for path in others:
            open_and_check(path)
        self.start_live(plain=False)
        open_and_check(local)
        self.start_live(apply_edits=False)
        open_and_check(local)

    def test_uncertain_fixes(self):
        source = ("t: technology = {}\n"
                  "ship_event = { id = probe.1 fromfrom = country immediate = { set_country_flag = seen } }")
        entry = self.root / "src/mod.pdx"
        entry.write_text(source)
        script = self.root / "common/inline_scripts/shared.txt"
        script.parent.mkdir(parents=True)
        script.write_text("arez = physics")
        tech = self.root / "common/technology/test.txt"
        tech.parent.mkdir()
        tech.write_text("a = { inline_script = shared }\nb = { inline_script = shared }")
        self.start_live()
        for path in (entry, script):
            self.step("textDocument/didOpen", {"textDocument": dict(
                uri=path.as_uri(), languageId="pdxtra", version=1, text=path.read_text())})
            for d in self.reports[path.as_uri()]:
                self.assertFalse(self.fixes(path, d))
        errors = self.reports[entry.as_uri()]
        self.assertTrue(any(d["code"] == "missing-field" and "area" in d["message"] for d in errors))
        mismatch = next(d for d in errors if d["code"] == "scope-mismatch")
        self.assertIn("Expected country, found ship", mismatch["message"])
        self.assertIn("FROMFROM as country", mismatch["message"])
        shared, = self.reports[script.as_uri()]
        self.assertEqual(shared["code"], "unknown-field")
        self.assertEqual(len(shared["relatedInformation"]), 2)

    def test_field_quick_fixes(self):
        store = self.root.parent / "store"
        self.env["PDX_RULES_DIR"] = str(store)
        for revision, rules in [("a", "enabled = yes"), ("b", "enabled = bool enablex = bool")]:
            config = store / (revision * 40) / "config/test.cwt"
            config.parent.mkdir(parents=True)
            config.write_text(f"types = {{ type[test] = {{ path = game/common/test }} }}\ntest = {{ {rules} }}")
        manifest = self.root / "pdx.toml"
        def pin(revision):
            return '[rules]\nrevision = "' + revision * 40 + '"'

        manifest.write_text(pin("a"))
        plain = self.root / "common/test/test.txt"
        plain.parent.mkdir(parents=True)
        plain.write_text("")
        self.start_live(tokens=True, hints=True)
        for path, owner in [(self.entry, "a: test"), (plain, "b")]:
            source = owner + ' = { # 🌍\r\n  enablez  = yes # keep\r\n}'
            path.write_bytes(source.encode())
            uri = path.as_uri()
            self.step("textDocument/didOpen", {"textDocument": dict(
                uri=uri, languageId="pdxtra", version=1, text=source)})
            typo = next(d for d in self.reports[uri] if d["code"] == "unknown-field")
            self.assertFalse(self.fixes(path, typo, only="source"))
            self.assertFalse(self.fixes(path, dict(typo, message="obsolete")))
            start = dict(line=0, character=0)
            self.assertFalse(self.fixes(path, typo, selection=dict(start=start, end=start)))
            self.assertFalse(self.fixes(self.game / path.name, typo))
            command, = self.fixes(path, typo)
            manifest.write_text(pin("b"))
            self.assertIn("error", self.request("workspace/executeCommand", command))
            manifest.write_text(pin("a"))
            config = store / ("a" * 40) / "config/test.cwt"
            original = config.read_text()
            config.write_text(original.replace("enabled = yes", "enabled = no"))
            self.assertIn("error", self.request("workspace/executeCommand", command))
            config.write_text(original)
            self.execute_fix(command, path, 1, accept=False)
            self.assertEqual(path.read_bytes(), source.encode())
            edit = self.execute_fix(command, path, 1)
            self.assertEqual(edit, dict(range=typo["range"], text="enabled"))
            tokens, hints = self.refreshes, self.hint_refreshes
            self.step("textDocument/didChange", {"textDocument": dict(uri=uri, version=2),
                      "contentChanges": [edit]}, (path, source.replace("enablez", "enabled")))
            self.assertFalse(self.reports[uri])
            self.assertGreater(self.refreshes, tokens)
            self.assertGreater(self.hint_refreshes, hints)
            self.assertFalse(self.fixes(path, typo))
            self.assertIn("error", self.request("workspace/executeCommand", command))
            empty = owner + " = {}"
            self.step("textDocument/didChange", {"textDocument": dict(uri=uri, version=3),
                      "contentChanges": [dict(text=empty)]}, (path, empty))
            missing, = self.reports[uri]
            self.assertEqual(missing["code"], "missing-field")
            insert, = self.fixes(path, missing)
            edit = self.execute_fix(insert, path, 3)
            position = dict(line=0, character=empty.index("{") + 1)
            self.assertEqual(edit, dict(range=dict(start=position, end=position), text=" enabled = yes "))
            fixed = owner + " = { enabled = yes }"
            self.step("textDocument/didChange", {"textDocument": dict(uri=uri, version=4),
                      "contentChanges": [edit]}, (path, fixed))
            self.assertFalse(self.reports[uri])
            self.step("textDocument/didClose", {"textDocument": dict(uri=uri)})
        manifest.write_text(pin("b"))
        self.step("workspace/didChangeWatchedFiles", {"changes": [{"uri": manifest.as_uri(), "type": 2}]})
        self.step("textDocument/didOpen", {"textDocument": dict(
            uri=uri, languageId="plaintext", version=5, text=source)})
        self.assertEqual({d["code"] for d in self.reports[uri]}, {"missing-field", "unknown-field"})
        for diagnostic in self.reports[uri]:
            self.assertFalse(self.fixes(path, diagnostic))

    def test_localization_encoding_change_preserves_unsaved_text(self):
        path = self.root / "localisation/test_l_english.yml"
        path.parent.mkdir()
        saved = 'l_english:\r\n key:0 "Échos 🌍"\r\n other:0 "$key$"\r\n bad:0 "Text"'
        path.write_bytes(saved.encode("utf-8"))
        self.start_live()
        uri = path.as_uri()
        overlay = saved[:-1].replace("Échos", "Modifié")
        doc = dict(uri=uri, languageId="yaml", version=1, text=overlay)
        self.step("textDocument/didOpen", {"textDocument": doc}, (path, overlay))
        def action():
            missing = next(d for d in self.reports[uri] if d["code"] == "missing-localization-bom")
            command, = self.fixes(path, missing)
            return command

        stale = action()
        self.execute_fix(stale, path, 1, accept=False)
        self.assertEqual(path.read_bytes(), saved.encode())
        for bom in ("\ufeff", ""):
            path.write_bytes((bom + saved).encode("utf-8"))
            if bom:
                self.assertIn("error", self.request("workspace/executeCommand", stale))
            changed = self.step("workspace/didChangeWatchedFiles", {
                "changes": [{"uri": uri, "type": 2}],
            }, (path, bom + overlay))
            codes = [d["code"] for d in changed[uri]["diagnostics"]]
            self.assertIn("malformed-localization-entry", codes)
            self.assertEqual("missing-localization-bom" in codes, not bom)

        command = action()
        edit = self.execute_fix(command, path, 1)
        self.assertIn("error", self.request("workspace/executeCommand", command))
        start = dict(line=0, character=0)
        self.assertEqual(edit, dict(range=dict(start=start, end=start), text="\ufeff"))
        marked = "\ufeff" + overlay
        self.step("textDocument/didChange", {"textDocument": dict(uri=uri, version=2),
                  "contentChanges": [edit]}, (path, marked))
        self.assertEqual(path.read_bytes(), saved.encode())
        self.assertIn("error", self.request("workspace/executeCommand", command))
        path.write_bytes(marked.encode())
        for text in (marked, overlay):
            self.step("textDocument/didClose", {"textDocument": dict(uri=uri)})
            self.step("textDocument/didOpen", {"textDocument": dict(doc, text=text)})
            remaining, = self.reports[uri]
            self.assertEqual(remaining["code"], "malformed-localization-entry")
            self.assertEqual(remaining["range"]["start"]["line"], 3)
            self.assertFalse(self.fixes(path, remaining))
            result = self.request("textDocument/definition", {
                "textDocument": dict(uri=uri), "position": dict(line=2, character=13),
            })["result"]
            self.assertEqual(result[0]["range"]["start"], dict(line=1, character=1))

    def test_document_registration(self):
        self.start_live(definitions=True)
        expected = {"textDocument/didOpen", "textDocument/didChange", "textDocument/didClose"}
        def methods(path):
            return {method for method, pattern in self.selectors.values()
                    if pattern == path.as_posix()}

        self.assertEqual(methods(self.root / "pdx.toml"), expected)
        expected.update({"textDocument/hover", "textDocument/completion", "textDocument/definition", "textDocument/references", "textDocument/rename", "textDocument/documentSymbol"})
        self.assertEqual(methods(self.root / "events/broken.txt"), expected)
        self.assertEqual(methods(self.entry), expected)
        new = self.root / "events/added.txt"
        new.write_text("country_event = {")
        watch = {"changes": [{"uri": new.as_uri(), "type": 1}]}
        changed = self.step("workspace/didChangeWatchedFiles", watch)
        self.assertEqual(methods(new), expected)
        self.assertEqual(set(changed), {new.as_uri()})
        new.unlink()
        watch["changes"][0]["type"] = 3
        changed = self.step("workspace/didChangeWatchedFiles", watch)
        self.assertFalse(methods(new))
        self.assertEqual(changed[new.as_uri()]["diagnostics"], [])

    def test_full_check_retains_override_warning(self):
        self.game.mkdir()
        (self.game / "launcher-settings.json").write_text('{"version":"Test v4.6.2 (0abc)"}')
        manifest = self.root / "pdx.toml"
        manifest.write_text('[rules.overrides]\n"army.resources" = { from = "country" }')
        self.start_live()
        warning, = self.reports[manifest.as_uri()]
        self.assertEqual(warning["code"], "redundant-rule-override")
        self.assertEqual(warning["severity"], 2)

    def test_unsaved_rule_override(self):
        manifest = self.root / "pdx.toml"
        source = ("scripted_trigger country_only<country>() { is_ai = yes }\n"
                  "a: army = { potential = { from = { is_ai = yes } } }")
        (self.root / "src/mod.pdx").write_text(source)

        def offered():
            pos = position(source.encode(), source.rindex("is_ai"), "utf-16")
            return "country_only" in [i["label"] for i in self.completion(self.entry, pos)["result"]]

        self.start_live(hints=True)
        self.step("textDocument/didOpen", {"textDocument": {
            "uri": self.entry.as_uri(), "version": 1, "languageId": "pdxtra", "text": source}})
        error, = self.reports[self.entry.as_uri()]
        self.assertEqual(error["code"], "scope-mismatch")
        doc = dict(uri=manifest.as_uri(), languageId="toml", version=1, text="")
        self.step("textDocument/didOpen", {"textDocument": doc})

        def edit(version, text):
            self.step("textDocument/didChange", {
                "textDocument": {"uri": manifest.as_uri(), "version": version},
                "contentChanges": [{"text": text}],
            }, (manifest, text))
            return self.reports[manifest.as_uri()]

        self.assertIn("Current scope: species", self.hover(self.entry, "is_ai"))
        self.assertEqual(self.hints(self.entry, source)[-1]["label"], "species")
        refreshes = self.hint_refreshes
        self.assertFalse(offered())
        override = '[rules.overrides]\n"army.potential" = { from = "country" }'
        self.assertEqual(edit(2, override), [])
        self.assertTrue(offered())
        self.assertIn("Current scope: country", self.hover(self.entry, "is_ai"))
        self.assertGreater(self.hint_refreshes, refreshes)
        self.assertEqual(self.hints(self.entry, source)[-1]["label"], "country")
        self.assertEqual(self.reports[self.entry.as_uri()], [])
        warning, = edit(3, override.replace("country", "species"))
        self.assertFalse(offered())
        self.assertEqual(warning["code"], "redundant-rule-override")
        self.assertEqual(warning["severity"], 2)
        self.assertEqual(self.reports[self.entry.as_uri()], [error])
        missing, = edit(4, override.replace("potential", "missing"))
        self.assertEqual(missing["code"], "unknown-rule-path")
        self.assertEqual(missing["severity"], 1)
        self.assertEqual(missing["range"]["start"], {"line": 1, "character": 0})
        self.assertEqual(edit(5, override), [])
        self.assertEqual(self.reports[self.entry.as_uri()], [])
        self.assertEqual(edit(6, ""), [])
        self.assertEqual(self.reports[self.entry.as_uri()], [error])

    def test_unsaved_entry_path_changes_module_discovery(self):
        self.start_live()
        manifest = self.root / "pdx.toml"
        entry = self.root / "features/story/start.pdx"
        entry.parent.mkdir(parents=True)
        entry.write_text("module = events")
        text = '[project]\nentry = "features/story/start.pdx"'
        doc = dict(uri=manifest.as_uri(), languageId="toml", version=1, text=text)
        self.step("textDocument/didOpen", {"textDocument": doc}, (manifest, text))
        self.assertEqual(self.reports[self.entry.as_uri()], [])
        self.assertEqual(self.reports[entry.as_uri()][0]["code"], "missing-module")

        child = entry.with_name("events.pdx")
        child.write_text("")
        watch = {"changes": [{"uri": child.as_uri(), "type": 1}]}
        self.step("workspace/didChangeWatchedFiles", watch, (manifest, text))
        self.assertEqual(self.reports[entry.as_uri()], [])

    def test_unsaved_flag_kind_changes_update_plain_files(self):
        module = self.root / "src/mod.pdx"
        saved = "country_flag = echo_heard"
        module.write_text(saved)
        reader = self.root / "common/scripted_triggers/listen.txt"
        reader.parent.mkdir(parents=True)
        reader.write_text("listen = { has_country_flag = echo_heard }")
        self.start_live()
        self.assertEqual(self.reports[reader.as_uri()], [])
        doc = dict(uri=module.as_uri(), languageId="pdx", version=1, text=saved)
        self.step("textDocument/didOpen", {"textDocument": doc})
        draft = "\nplanet_flag = echo_heard"
        changed = self.step("textDocument/didChange", {
            "textDocument": {"uri": module.as_uri(), "version": 2},
            "contentChanges": [{"text": draft}],
        }, (module, draft))
        error, = changed[reader.as_uri()]["diagnostics"]
        self.assertEqual(error["code"], "flag-kind-mismatch")
        self.assertEqual(error["severity"], 1)
        related, = error["relatedInformation"]
        self.assertEqual(related["location"]["uri"], module.as_uri())
        self.assertEqual(related["location"]["range"]["start"], {"line": 1, "character": 14})
        self.step("textDocument/didClose", {"textDocument": {"uri": module.as_uri()}})
        self.assertEqual(self.reports[reader.as_uri()], [])

    def test_new_module_and_unsaved_declaration(self):
        self.start_live()
        module = self.root / "src/echo.pdx"
        module.write_text("cost =")
        watch = {"changes": [{"uri": module.as_uri(), "type": 1}]}
        self.step("workspace/didChangeWatchedFiles", watch)
        draft = self.reports[module.as_uri()]
        self.assertCountEqual([d["code"] for d in draft], ["outside-build", "missing-value"])
        module.write_text("country_event = { id = echo.1 is_triggered_only = yes hide_window = yes }")
        watch["changes"][0]["type"] = 2
        self.step("workspace/didChangeWatchedFiles", watch)
        warning, = self.reports[module.as_uri()]
        self.assertEqual(warning["severity"], 2)
        self.assertEqual(warning["range"]["start"], {"line": 0, "character": 0})

        text = "module = echo"
        doc = dict(uri=self.entry.as_uri(), languageId="pdx", version=1, text=text)
        changed = self.step("textDocument/didOpen", {"textDocument": doc}, (self.entry, text))
        self.assertEqual(changed[module.as_uri()]["diagnostics"], [])
        self.step("textDocument/didClose", {"textDocument": {"uri": self.entry.as_uri()}})
        self.assertEqual(self.reports[module.as_uri()], [warning])

    def test_unsaved_script_definition(self):
        self.start_live()
        entry = self.entry
        event = self.root / "events/broken.txt"
        script = "scripted_trigger knows<country>(TECH) { has_technology = $TECH$ }"
        source = "tech_probe: technology = {}\n" + script
        call = "country_event = { id = p.1 trigger = { knows = { TECH = tech_probe } } }"
        for path, text in [(entry, source), (event, call)]:
            doc = dict(uri=path.as_uri(), languageId="plaintext", version=1, text=text)
            self.send({"method": "textDocument/didOpen", "params": {"textDocument": doc}})
        for name, line, column in [("knows", 1, script.index("knows")), ("tech_probe", 0, 0)]:
            self.assertEqual(self.definition(event, dict(line=0, character=call.index(name)))["result"], [{
                "uri": entry.as_uri(), "range": {
                    "start": dict(line=line, character=column),
                    "end": dict(line=line, character=column + len(name)),
                },
            }])

    def test_definition_from_hidden_bom_translation(self):
        path = self.root / "localisation/test_l_english.yml"
        path.parent.mkdir()
        text = 'l_english:\r\n probe.1.name:0 "Test"\r\n other:0 "é $probe.1.name$"'
        path.write_bytes(("\ufeff" + text).encode())
        self.start_live()
        doc = dict(uri=path.as_uri(), languageId="yaml", version=1, text=text)
        self.send({"method": "textDocument/didOpen", "params": {"textDocument": doc}})
        self.assertEqual(self.definition(path, dict(line=2, character=14))["result"], [{
            "uri": path.as_uri(), "range": {
                "start": dict(line=1, character=1), "end": dict(line=1, character=13),
            },
        }])

    def test_unsynced_definition_destinations(self):
        script = self.root / "events/local.txt"
        script.write_text("country_event = { id = local.1 }")
        source = "country_event = { id = probe.1 immediate = { country_event = { id = local.1 } } }"
        (self.root / "src/mod.pdx").write_text(source)
        self.start_live(plain=False, definitions=True)
        self.assertIn(script, self.selected)
        self.assertNotIn(("textDocument/hover", script.as_posix()), self.selectors.values())
        self.assertIsNone(self.hover(script, "id"))
        self.assertNotIn(("textDocument/completion", script.as_posix()), self.selectors.values())
        self.assertIsNone(self.completion(script, dict(line=0, character=0))["result"])
        items = self.completion(self.entry, dict(line=0, character=source.index("local.1")))["result"]
        self.assertIn("local.1", [i["label"] for i in items])
        self.assertNotIn(("textDocument/definition", script.as_posix()), self.selectors.values())
        self.assertNotIn(("textDocument/references", script.as_posix()), self.selectors.values())
        self.assertIsNone(self.references(script, dict(line=0, character=0))["result"])
        self.assertEqual(self.outline(script), [])
        self.assertNotIn(("textDocument/documentSymbol", script.as_posix()), self.selectors.values())
        self.assertNotIn(script.as_uri(), self.reports)
        target, = self.definition(self.entry, dict(line=0, character=source.index("local.1")))["result"]
        self.assertEqual(target["uri"], script.as_uri())
        results = self.references(self.entry, dict(line=0, character=source.index("local.1")), True)["result"]
        self.assertCountEqual([r["uri"] for r in results], [script.as_uri(), self.entry.as_uri()])

    def test_external_inline_target_references_require_a_project_token(self):
        self.game.mkdir()
        (self.game / "launcher-settings.json").write_text('{"version":"Test v4.6.2 (0abc)"}')
        scripts = self.game / "common/inline_scripts"
        scripts.mkdir(parents=True)
        (scripts / "save.txt").write_text("save_event_target_as = friend")
        (scripts / "read.txt").write_text("event_target:friend = { set_country_flag = seen }")
        (scripts / "arg.txt").write_text("event_target:$TARGET$ = { set_country_flag = seen }")
        source = """country_event = { id = test.1 immediate = {
    inline_script = save
    inline_script = read
    inline_script = { script = arg TARGET = friend }
    event_target:friend = { set_country_flag = seen }
} }"""
        (self.root / "src/mod.pdx").write_text(source)
        self.start_live()

        def pos(line, token):
            return dict(line=line, character=source.splitlines()[line].index(token))

        for line in (1, 2, 3):
            self.assertEqual(self.references(self.entry, pos(line, "inline_script"), True)["result"], [])
        expected = []
        for line in (3, 4):
            start = pos(line, "friend")
            end = dict(line=line, character=start["character"] + len("friend"))
            expected.append({"uri": self.entry.as_uri(), "range": {"start": start, "end": end}})
        for line in (3, 4):
            self.assertEqual(self.references(self.entry, pos(line, "friend"))["result"], expected)

    def test_external_setters_and_inline_definitions(self):
        self.game.mkdir()
        (self.game / "launcher-settings.json").write_text('{"version":"Test v4.6.2 (0abc)"}')
        common = self.game / "common"
        setter = common / "scripted_effects/write.txt"
        template = common / "inline_scripts/template.txt"
        caller = common / "technology/tech.txt"
        for path in (setter, template, caller):
            path.parent.mkdir(parents=True)
        setter.write_text("mark = { set_country_flag = greeted }")
        template.write_text("tech_$n$ = {}")
        caller.write_text("inline_script = { script = template n = 447 }")
        (template.parent / "test.txt").write_text("has_technology = tech_447")
        source = "probe: scripted_trigger = { has_country_flag = greeted has_technology = tech_447 inline_script = test }"
        (self.root / "src/mod.pdx").write_text(source)
        self.start_live()
        # External literals have a definition but no project name at the call.
        call = dict(line=0, character=source.index("inline_script"))
        self.assertEqual(self.references(self.entry, call)["result"], [])
        target, = self.definition(self.entry, call)["result"]
        self.assertEqual(target["uri"], template.as_uri())
        for name, path, spelling in [("greeted", setter, "greeted"), ("tech_447", template, "tech_$n$")]:
            with self.subTest(name=name):
                self.assertEqual(self.search(name), [])
                result = self.definition(self.entry, dict(line=0, character=source.index(name)))["result"]
                pos = dict(line=0, character=source.index(name))
                self.assertEqual(self.references(self.entry, pos, True)["result"], [{
                    "uri": self.entry.as_uri(), "range": {
                        "start": pos, "end": dict(line=0, character=source.index(name) + len(name)),
                    },
                }])
                start = path.read_text().index(spelling)
                self.assertEqual(result, [{"uri": path.as_uri(), "range": {
                    "start": dict(line=0, character=start),
                    "end": dict(line=0, character=start + len(spelling)),
                }}])

    def test_plain_files_disabled(self):
        script = self.root / "common/inline_scripts/fields.txt"
        script.parent.mkdir(parents=True)
        script.write_text("is_ai = maybe")
        (self.root / "src/mod.pdx").write_text("wrapper: scripted_trigger = { inline_script = fields }")
        self.start_live(plain=False)
        self.assertFalse(self.selectors)
        self.assertIsNone(self.definition(script, dict(line=0, character=0))["result"])
        self.assertEqual(set(self.reports), {self.entry.as_uri(), (self.root / "pdx.toml").as_uri()})
        self.assertTrue(self.reports[self.entry.as_uri()])
        # Even a client sending a plain overlay must not change the .pdx report.
        doc = dict(uri=script.as_uri(), languageId="plaintext", version=1, text="is_ai = yes")
        self.assertFalse(self.step("textDocument/didOpen", {"textDocument": doc}))
        doc = dict(uri=self.entry.as_uri(), languageId="pdx", version=1, text="")
        changed = self.step("textDocument/didOpen", {"textDocument": doc}, (self.entry, ""))
        self.assertEqual(changed[self.entry.as_uri()]["diagnostics"], [])

    def test_burst(self):
        self.start_live()
        uri = self.entry.as_uri()
        doc = dict(uri=uri, languageId="pdx", version=1, text=SOURCE)
        self.step("textDocument/didOpen", {"textDocument": doc})
        for version in range(2, 52):
            self.send({"method": "textDocument/didChange", "params": {
                "textDocument": dict(uri=uri, version=version),
                "contentChanges": [{"text": "" if version == 51 else SOURCE * 2}],
            }})
        self.send({"method": "pdxtra/waitForDiagnostics", "id": 99})
        reports = []
        while (event := receive(self.live)).get("id") != 99:
            self.assertEqual(event["method"], "textDocument/publishDiagnostics")
            reports.append(event["params"])
        self.assertEqual(reports, [dict(uri=uri, version=51, diagnostics=[])])

    def test_cold_start(self):
        self.game.mkdir()
        (self.game / "launcher-settings.json").write_text('{"version":"Test v4.6.2 (0abc)"}')
        entry = self.root / "src/mod.pdx"
        entry.write_text("tech_probe: technology = { area = physics tier = 1 category = { computing } "
                         "cost = 2000 weight = 10 prerequisites = { tech_missing } }")
        events = session(self.env, [
            {"method": "initialize", "id": 1, "params": {
                "rootUri": self.root.as_uri(), "capabilities": {},
            }},
            {"method": "initialized", "params": {}},
            {"method": "shutdown", "id": 2},
            {"method": "exit"},
        ])
        self.assertEqual(events[0]["id"], 1)
        statuses = [e["params"]["reduced"] for e in events if e.get("method") == "pdxtra/status"]
        self.assertEqual(statuses, [True, False])
        local, full = [e["params"]["diagnostics"] for e in events
                       if e.get("method") == "textDocument/publishDiagnostics"
                       and e["params"]["uri"] == entry.as_uri()]
        self.assertEqual(local, [])
        self.assertTrue(any(d["code"] == "unknown-reference" and "tech_missing" in d["message"]
                            for d in full))

    def test_missing_dependency_keeps_checks_incomplete(self):
        self.game.mkdir()
        (self.game / "launcher-settings.json").write_text('{"version":"Test v4.6.2 (0abc)"}')
        (self.root / "pdx.toml").write_text("[dependencies]\npartner = { path = '../missing' }")
        events = session(self.env, [
            {"method": "initialize", "id": 1, "params": {
                "rootUri": self.root.as_uri(), "capabilities": {},
            }},
            {"method": "initialized", "params": {}},
            {"method": "shutdown", "id": 2},
            {"method": "exit"},
        ])
        statuses = [e["params"] for e in events if e.get("method") == "pdxtra/status"]
        self.assertEqual([s["reduced"] for s in statuses], [True, True])
        self.assertIn("dependency", statuses[-1]["reason"])
        self.assertTrue(any(d["code"] == "missing-dependency" for e in events
                            if e.get("method") == "textDocument/publishDiagnostics"
                            for d in e["params"]["diagnostics"]))

    def test_symlink_workspace(self):
        alias = self.root.parent / "alias"
        try:
            alias.symlink_to(self.root, target_is_directory=True)
        except OSError as error:
            self.skipTest(str(error))
        self.root = alias
        self.start_live(workspace=alias / "src")
        uri = self.entry.as_uri()
        self.assertIn(uri, self.reports)
        self.assertEqual(self.glob, alias.as_posix() + "/**/*")
        doc = {"uri": uri, "version": 1, "languageId": "pdx", "text": SOURCE}
        self.step("textDocument/didOpen", {"textDocument": doc})
        reports = self.step("textDocument/didChange", {
            "textDocument": {"uri": uri, "version": 2},
            "contentChanges": [{"text": ""}],
        }, (self.entry, ""))
        self.assertEqual(reports[uri]["version"], 2)
        self.assertEqual(reports[uri]["diagnostics"], [])

    def test_symlink_to_source_directory(self):
        alias = self.root.parent / "source"
        try:
            alias.symlink_to(self.root / "src", target_is_directory=True)
        except OSError as error:
            self.skipTest(str(error))
        self.start_live(workspace=alias)
        uri = (alias / "mod.pdx").as_uri()
        self.assertIn(uri, self.reports)
        self.assertIn((self.root / "pdx.toml").as_uri(), self.reports)
        doc = {"uri": uri, "version": 1, "languageId": "pdx", "text": ""}
        reports = self.step("textDocument/didOpen", {"textDocument": doc}, (self.entry, ""))
        self.assertEqual(reports[uri]["diagnostics"], [])

    def test_literal_watch_path(self):
        self.root = self.root.rename(self.root.parent / "[4.6] TestMod")
        self.start_live()
        self.assertTrue(self.glob.endswith("/[[]4.6[]] TestMod/**/*"), self.glob)

    def test_unsaved_suppression_clears_diagnostic(self):
        source = ("tech_probe: technology = { area = physics tier = 1 "
                  "category = { computing } start_tech = yes\ntier = 2 }")
        (self.root / "src/mod.pdx").write_text(source)
        self.start_live()
        uri = self.entry.as_uri()
        doc = dict(uri=uri, languageId="pdx", version=1, text=source)
        self.step("textDocument/didOpen", {"textDocument": doc})
        self.assertEqual([d["code"] for d in self.reports[uri]], ["duplicate-field"])

        comment = "# pdx-ignore-next-line duplicate-field\n"
        start = {"line": 1, "character": 0}
        reports = self.step("textDocument/didChange", {
            "textDocument": {"uri": uri, "version": 2},
            "contentChanges": [{"range": {"start": start, "end": start}, "text": comment}],
        }, (self.entry, source.replace("tier = 2", comment + "tier = 2")))
        self.assertEqual(reports[uri]["version"], 2)
        self.assertEqual(reports[uri]["diagnostics"], [])

    def test_incremental(self):
        for encoding in ("utf-16", "utf-8"):
            with self.subTest(encoding=encoding):
                source = "tech_probe: technology = { area = society cost = 1 weight = 1 category = { biology } }"
                source = "# é🚀\r\n" + source.replace("cost", "tier = 1 cost")
                path = self.root / "src/mod.pdx"
                path.write_bytes(source.encode())
                self.start_live(encoding)
                uri = path.as_uri()
                doc = {"uri": uri, "version": 1, "languageId": "pdx", "text": source}
                self.step("textDocument/didOpen", {"textDocument": doc})
                start = position("# é🚀".encode(), len("# é🚀".encode()), encoding)
                end = position(source.encode(), source.encode().index(b"cost"), encoding)
                prefix = "\r\ntech_probe: technology = { area = society "
                for version, tier in [(2, ""), (3, "tier = 1 "), (4, "")]:
                    text = source.replace("tier = 1 ", tier)
                    reports = self.step("textDocument/didChange", {
                        "textDocument": {"uri": uri, "version": version},
                        "contentChanges": [{"range": {"start": start, "end": end},
                                            "text": prefix + tier}],
                    }, (path, text))
                    self.assertEqual(reports[uri]["version"], version)
                    items = reports[uri]["diagnostics"]
                    if tier:
                        self.assertEqual(items, [])
                    else:
                        self.assertEqual(items[0]["code"], "missing-field")
                        self.assertIn("tier", items[0]["message"])
                    end = position(text.encode(), text.encode().index(b"cost"), encoding)
                closed = self.step("textDocument/didClose", {"textDocument": {"uri": uri}})
                self.assertEqual(closed[uri]["diagnostics"], [])
                self.assertNotIn("version", closed[uri])

    def test_unreadable_file_does_not_block_later_edits(self):
        script = self.root / "common/inline_scripts/fields.txt"
        script.parent.mkdir(parents=True)
        script.write_text("is_ai = maybe")
        source = "wrapper: scripted_trigger = { inline_script = fields }"
        (self.root / "src/mod.pdx").write_text(source)
        self.start_live()
        uri = self.entry.as_uri()
        doc = dict(uri=uri, languageId="pdx", version=1, text=source)
        self.step("textDocument/didOpen", {"textDocument": doc})
        original = self.reports[uri]
        self.assertTrue(original)

        script.write_bytes(b"\xff")
        watch = {"changes": [{"uri": script.as_uri(), "type": 2}]}
        self.send({"method": "workspace/didChangeWatchedFiles", "params": watch})
        self.send({"method": "pdxtra/waitForDiagnostics", "id": 99})
        errors = []
        while (event := receive(self.live)).get("id") != 99:
            self.handle_registration(event)
            if event.get("method") == "window/showMessage":
                errors.append(event["params"]["message"])
            elif event.get("method") == "textDocument/publishDiagnostics":
                self.reports[event["params"]["uri"]] = event["params"]["diagnostics"]
        self.assertEqual(len(errors), 1)
        self.assertIn(script.name, errors[0])
        self.assertNotEqual(self.reports[uri], original)

        self.send({"method": "textDocument/didChange", "params": {
            "textDocument": dict(uri=uri, version=2),
            "contentChanges": [{"text": source + " "}],
        }})
        self.send({"method": "pdxtra/waitForDiagnostics", "id": 99})
        event = receive(self.live)
        self.assertEqual(event.get("method"), "textDocument/publishDiagnostics", event)
        self.assertEqual(event["params"]["version"], 2)
        self.assertEqual(event["params"]["diagnostics"], self.reports[uri])
        self.assertEqual(receive(self.live)["id"], 99)

        script.write_text("is_ai = maybe")
        self.step("workspace/didChangeWatchedFiles", watch, (self.entry, source + " "))
        self.assertEqual(self.reports[uri], original)

    def test_watch_and_cross_file(self):
        (self.game / "common/technology").mkdir(parents=True)
        (self.game / "launcher-settings.json").write_text('{"version":"Test v4.6.2 (0abc)"}')
        (self.root / "src/mod.pdx").write_text(
            "tech_probe: technology = { area = physics tier = 1 category = { computing } "
            "cost = 2000 weight = 10 prerequisites = { tech_target } }"
        )
        path = self.root / "common/technology/test.txt"
        path.parent.mkdir(parents=True)
        self.start_live()
        def watch(file, kind, overlay=None):
            return self.step("workspace/didChangeWatchedFiles", {
                "changes": [{"uri": file.as_uri(), "type": kind}]
            }, overlay)
        good = "tech_target = {}"
        bad = "tech_renamed = {}"
        path.write_text(good)
        watch(path, 1)
        doc = {"uri": path.as_uri(), "version": 1, "languageId": "txt", "text": good}
        self.step("textDocument/didOpen", {"textDocument": doc})
        reports = self.step("textDocument/didChange", {
            "textDocument": {"uri": path.as_uri(), "version": 2},
            "contentChanges": [{"text": bad}],
        }, (path, bad))
        self.assertIn("unknown-reference", [d["code"] for d in reports[self.entry.as_uri()]["diagnostics"]])
        self.assertFalse(watch(path, 2, (path, bad)))
        self.step("textDocument/didClose", {"textDocument": {"uri": path.as_uri()}})
        for text in (bad, good):
            path.write_text(text)
            watch(path, 2)
        path.unlink()
        watch(path, 3)
        manifest = self.root / "pdx.toml"
        manifest.write_text('[rules]\nrevision = "' + "a" * 40 + '"')
        self.assertTrue(watch(manifest, 2)[manifest.as_uri()]["diagnostics"])
        manifest.write_text("")
        watch(manifest, 2)

    def test_open_manifest_and_outside_file(self):
        self.start_live()
        manifest = self.root / "pdx.toml"
        doc = {"uri": (self.root.parent / "pdx.toml").as_uri(),
               "version": 5, "languageId": "toml", "text": "[rules"}
        self.assertFalse(self.step("textDocument/didOpen", {"textDocument": doc}))
        doc["uri"] = manifest.as_uri()
        reports = self.step("textDocument/didOpen", {"textDocument": doc},
                            (manifest, doc["text"]))
        self.assertEqual(reports[manifest.as_uri()]["version"], 5)
        self.assertEqual(reports[self.entry.as_uri()]["diagnostics"], [])
        self.step("textDocument/didClose", {"textDocument": {"uri": manifest.as_uri()}})

    def test_missing_installation(self):
        for encoding, column in [("utf-16", 11), ("utf-8", 12)]:
            with self.subTest(encoding=encoding):
                items = self.check_session(encoding, ["pdx.toml", "src/mod.pdx", "events/broken.txt"])[
                    "src/mod.pdx"
                ]
                self.assertEqual(
                    items[0]["range"],
                    {
                        "start": {"line": 1, "character": 12},
                        "end": {"line": 1, "character": 21},
                    },
                )
                self.assertEqual(items[1]["range"]["start"]["character"], column)

    def test_related_location(self):
        fixture = Path(
            "crates/pdx-analysis/tests/fixtures/event-target-overwrite/invalid.pdx"
        )
        (self.root / "src/mod.pdx").write_bytes(fixture.read_bytes())
        items = self.check_session("utf-16", ["pdx.toml", "src/mod.pdx", "events/broken.txt"])["src/mod.pdx"]
        self.assertTrue(items[0]["relatedInformation"])

    def test_inline_script(self):
        script = self.root / "common/inline_scripts/fields.txt"
        script.parent.mkdir(parents=True)
        script.write_bytes(b"is_ai = maybe")
        (self.root / "src/mod.pdx").write_bytes(
            b"wrapper: scripted_trigger = { inline_script = fields }"
        )
        items = self.check_session("utf-16", [
            "pdx.toml", "src/mod.pdx", "events/broken.txt", "common/inline_scripts/fields.txt"
        ])["src/mod.pdx"]
        self.assertEqual(
            items[0]["relatedInformation"][0]["location"]["uri"], script.as_uri()
        )

    def test_manifest(self):
        (self.root / "pdx.toml").write_bytes(b'[rules]\nrevision = "bad"')
        self.assertTrue(self.check_session("utf-16", ["pdx.toml"])["pdx.toml"])

    def test_saved_project_agreement(self):
        def write(path, text):
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_bytes(text.encode())

        store = self.root.parent / "store"
        self.env["PDX_RULES_DIR"] = str(store)
        pin = "a" * 40
        write(store / pin / "config/test.cwt", """\
types = {
    type[technology] = { path = "game/common/technology" }
    type[trait] = { path = "game/common/traits" }
}
technology = {
    ## cardinality = 0..inf
    requires = <technology>
    ## cardinality = 0..1
    enabled = bool
    ## cardinality = 0..1
    title = localisation
}
""")
        # An absolute dependency path triggers a manifest warning in full mode.
        partner = self.root.parent / "partner"
        write(partner / "common/technology/partner.txt", "partner_tech = {}")
        write(partner / "common/traits/other.txt", "game_tech = {}")
        mod_text = partner / "localisation/partner_l_french_l_polish.yml"
        write(mod_text, '\ufeffl_french:\n title_key:0 "Salut"')
        write(partner / "localisation/other_l_polish.yml", '\ufeffl_polish:\n title_key:0 "Witaj"')
        write(partner / "localisation/other_l_french.yml", '\ufeffl_french:\n title_key:1 "Salut"')
        write(self.root / "pdx.toml", f"""\
[rules]
revision = "{pin}"
[dependencies]
partner = {{ path = "{partner.as_posix()}" }}
""")
        write(self.root / "common/technology/local.txt", "local_tech = { enabled = maybe }")
        write(self.root / "interface/broken.gfx", "spriteTypes = {")
        write(self.root / "localisation/bad_l_english.yml", "invalid")
        write(self.root / "out/events/generated.txt", "country_event = {")
        script = self.root / "common/inline_scripts/fields.txt"
        write(script, "enabled = maybe")
        write(self.root / "localisation/test_l_english.yml",
              '\ufeffl_english:\n title_key:0 "Échos 🌍"\n')
        write(self.root / "src/mod.pdx", """\
écho: tecnology = {}
probe: technology = {
    requires = partner_tech
    requires = local_tech
    requires = game_tech
    requires = missing_tech
    title = title_key
    inline_script = fields
}
""")
        game_file = self.game / "common/technology/game.txt"
        mod_file = partner / "common/technology/partner.txt"
        local = self.root / "common/technology/local.txt"

        def offers(source=None):
            data = source.encode() if source else self.entry.read_bytes()
            result = self.completion(self.entry, position(data, data.index(b"partner_tech"), encoding))
            return {item["label"] for item in result["result"]}

        def targets(name, source=None):
            data = source.encode() if source else self.entry.read_bytes()
            return self.definition(self.entry, position(data, data.index(name.encode()), encoding))["result"]

        def expected(path, name):
            data = path.read_bytes()
            start = data.index(name.encode())
            return {"uri": path.as_uri(), "range": {
                "start": position(data, start, encoding),
                "end": position(data, start + len(name), encoding),
            }}

        for full in (False, True):
            if full:
                write(self.game / "launcher-settings.json", '{"version":"Test v4.6.2 (0abc)"}')
                write(game_file, "# 🌍\n  game_tech = {}")
                write(self.game / "localisation/game_l_german.yml", '\ufeffl_german:\n title_key:0 "Hallo"')
            for encoding in ("utf-16", "utf-8"):
                with self.subTest(full=full, encoding=encoding):
                    files = [
                        "pdx.toml", "src/mod.pdx", "common/technology/local.txt",
                        "common/inline_scripts/fields.txt", "interface/broken.gfx",
                        "localisation/test_l_english.yml", "localisation/bad_l_english.yml",
                    ]
                    if full:
                        files.append("events/broken.txt")
                    self.start_live(encoding)
                    self.assertEqual(self.status["reduced"], not full)
                    titles = self.root / "localisation/test_l_english.yml"
                    visible = titles.read_text(encoding="utf-8-sig")
                    self.send({"method": "textDocument/didOpen", "params": {"textDocument": {
                        "uri": titles.as_uri(), "languageId": "yaml", "version": 1, "text": visible,
                    }}})
                    for version, title in enumerate(["Échos 🌍", "Changed", "Échos 🌍"], 1):
                        if version > 1:
                            self.send({"method": "textDocument/didChange", "params": {
                                "textDocument": {"uri": titles.as_uri(), "version": version},
                                "contentChanges": [{"text": visible.replace("Échos 🌍", title)}],
                            }})
                        expected_text = f"title_key (localization key)\nl_english (ordinary): {title}"
                        if full:
                            expected_text += "\nl_french (ordinary): Salut\nl_german (ordinary): Hallo\nl_polish (ordinary): Witaj"
                        self.assertEqual(self.hover(self.entry, "title_key", encoding), expected_text)
                    self.assertEqual(offers(), {"local_tech", "probe", "partner_tech", "game_tech"} if full else {"local_tech", "probe"})
                    self.assertEqual(targets("local_tech"), [expected(local, "local_tech")])
                    for name, path in (("game_tech", game_file), ("partner_tech", mod_file)):
                        self.assertEqual(targets(name), [expected(path, name)] if full else [])
                        self.assertNotIn(path.as_uri(), self.reports)
                    reports = self.check_session(encoding, files)
                    for path in ("common/technology/local.txt", "interface/broken.gfx",
                                 "localisation/bad_l_english.yml"):
                        self.assertTrue(reports[path], path)
                    source = reports["src/mod.pdx"]
                    codes = ["unknown-kind", "invalid-value"]
                    if full:
                        codes.append("unknown-reference")
                    self.assertCountEqual([d["code"] for d in source], codes)
                    items = {d["code"]: d for d in source}
                    typo = items["unknown-kind"]
                    self.assertEqual(typo["severity"], 1)
                    self.assertIn("Did you mean 'technology'?", typo["message"])
                    self.assertIn({"SuggestedKind": "technology"}, typo["data"]["arguments"])
                    related = items["invalid-value"]["relatedInformation"]
                    self.assertEqual(related[0]["location"]["uri"], script.as_uri())
                    if full:
                        self.assertIn({"Id": "missing_tech"},
                                      items["unknown-reference"]["data"]["arguments"])
                        warning, = reports["pdx.toml"]
                        self.assertEqual(warning["code"], "absolute-dependency-path")
                        self.assertEqual(warning["severity"], 2)
                    else:
                        self.assertEqual(reports["pdx.toml"], [])

        # Change the provider while the session is live, then reload from Workshop.
        write(game_file, "\n\ngame_tech = {}")
        write(mod_text, '\ufeffl_french:\n title_key:0 "Stale"')
        verified = self.hover(self.entry, "title_key", encoding)
        self.assertNotIn("l_french", verified)
        self.assertIn("Witaj", verified)
        mod_file.unlink()
        self.assertEqual(targets("game_tech"), [])
        self.assertEqual(targets("partner_tech"), [])
        workshop = self.root.parent / "steamapps/workshop/content/281990/123/common/technology/mod.txt"
        write(workshop, "  partner_tech = {}\ngame_tech = {}")
        steam = self.root.parent / "steamapps/common/Stellaris"
        steam.parent.mkdir(parents=True)
        self.game.rename(steam)
        self.game = steam
        self.env["STELLARIS_PATH"] = str(steam)
        game_file = steam / "common/technology/game.txt"
        manifest = self.root / "pdx.toml"
        write(manifest, f'[rules]\nrevision = "{pin}"\n[dependencies]\npartner = {{ workshop = "123" }}\n')
        self.start_live(encoding)
        unsaved = "# unsaved\n" + self.entry.read_text()
        self.step("textDocument/didOpen", {"textDocument": {
            "uri": self.entry.as_uri(), "languageId": "pdxtra", "version": 1, "text": unsaved,
        }}, (self.entry, unsaved))
        self.assertEqual(targets("partner_tech", unsaved), [expected(workshop, "partner_tech")])
        self.assertCountEqual(targets("game_tech", unsaved),
                              [expected(path, "game_tech") for path in (game_file, workshop)])
        write(game_file, "   game_tech = {}")
        write(workshop, "    partner_tech = {}")
        self.step("workspace/didChangeWatchedFiles", {"changes": [
            {"uri": manifest.as_uri(), "type": 2},
        ]}, (self.entry, unsaved))
        self.assertEqual(targets("partner_tech", unsaved), [expected(workshop, "partner_tech")])
        self.assertEqual(targets("game_tech", unsaved), [expected(game_file, "game_tech")])
        write(workshop, "replacement = {}")
        self.fresh_reports.clear()  # Workshop files live outside the project and game cache key.
        self.step("workspace/didChangeWatchedFiles", {"changes": [
            {"uri": manifest.as_uri(), "type": 2},
        ]}, (self.entry, unsaved))
        self.assertEqual(offers(unsaved), {"local_tech", "probe", "replacement", "game_tech"})

    def test_installed(self):
        (self.game / "common/technology").mkdir(parents=True)
        (self.game / "common/technology/test.txt").write_bytes(
            b"tech_space_science_1 = {}"
        )
        (self.game / "launcher-settings.json").write_bytes(
            b'{"version":"Test v4.6.2 (0abc)"}'
        )
        self.assertTrue(
            self.check_session("utf-16", ["pdx.toml", "src/mod.pdx", "events/broken.txt"])["src/mod.pdx"]
        )


if __name__ == "__main__":
    unittest.main()

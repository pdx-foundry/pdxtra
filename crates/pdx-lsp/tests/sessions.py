"""Run after cargo build -p pdx-cli -p pdx-lsp from the workspace root."""

import json
import os
from pathlib import Path
import subprocess
import tempfile
import unittest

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


def session(env, script):
    with subprocess.Popen(
        [BIN / "pdx-lsp"], stdin=subprocess.PIPE, stdout=subprocess.PIPE, env=env
    ) as process:
        for message in script:
            if message["method"] == "shutdown":
                send(process, {"method": "pdxtra/waitForDiagnostics", "id": 99})
                replies = []
                while (event := receive(process)).get("id") != 99:
                    replies.append(event)
                assert "result" in event, event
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


class SavedProject(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name).resolve() / "test mod"
        self.game = self.root.parent / "game"
        self.env = dict(
            os.environ,
            HOME=temp.name,
            USERPROFILE=temp.name,
            STELLARIS_PATH=str(self.game),
        )
        (self.root / "src").mkdir(parents=True)
        (self.root / "src/mod.pdx").write_bytes(SOURCE.encode())
        (self.root / "pdx.toml").write_bytes(b"")
        (self.root / "events").mkdir()
        (self.root / "events/broken.txt").write_bytes(b"country_event = {")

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
                "experimental": {"pdxtraProtocolVersion": 1},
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
        expected = json.loads(cli.stdout)["diagnostics"]
        reports = [
            e["params"]
            for e in events
            if e["method"] == "textDocument/publishDiagnostics"
        ]
        self.assertCountEqual(
            [r["uri"] for r in reports], [(self.root / f).as_uri() for f in files]
        )
        by_file = {}
        for file in files:
            path = self.root / file
            actual = next(
                r["diagnostics"] for r in reports if r["uri"] == path.as_uri()
            )
            by_file[file] = actual
            wanted = [d for d in expected if Path(d.get("path", "")) == Path(file)]
            self.assertEqual(len(actual), len(wanted))
            for item, diagnostic in zip(actual, wanted):
                self.assertEqual(item["code"], diagnostic["code"])
                self.assertEqual(item["message"], diagnostic["message"])
                self.assertEqual(
                    item["severity"],
                    {"error": 1, "warning": 2, "info": 3}[diagnostic["severity"]],
                )
                self.assertEqual(
                    item["range"],
                    {
                        key: position(path.read_bytes(), offset, encoding)
                        for key, offset in diagnostic["range"].items()
                    },
                )
                related = item.get("relatedInformation", [])
                self.assertEqual(len(related), len(diagnostic["related"]))
                for info, source in zip(related, diagnostic["related"]):
                    other = self.root / source["path"]
                    self.assertEqual(info["location"]["uri"], other.as_uri())
                    self.assertEqual(
                        info["location"]["range"],
                        {
                            key: position(other.read_bytes(), offset, encoding)
                            for key, offset in source["range"].items()
                        },
                    )
        return by_file

    def start_live(self, encoding="utf-16", workspace=None):
        self.entry = self.root / "src/mod.pdx"
        self.live = subprocess.Popen(
            [BIN / "pdx-lsp"], stdin=subprocess.PIPE, stdout=subprocess.PIPE, env=self.env
        )
        self.addCleanup(self.stop_live, self.live)
        self.registered = False
        self.reports = {}
        self.fresh_reports = {}
        self.init = [
            {"method": "initialize", "id": 1, "params": {
                "rootUri": (workspace or self.root).as_uri(),
                "capabilities": {
                    "general": {"positionEncodings": [encoding]},
                    "workspace": {"didChangeWatchedFiles": {"dynamicRegistration": True}},
                },
            }},
            {"method": "initialized", "params": {}},
        ]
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
            if event.get("method") == "client/registerCapability":
                self.registered = True
                registration = event["params"]["registrations"][0]
                self.glob = registration["registerOptions"]["watchers"][0]["globPattern"]
                self.assertEqual(registration["method"], "workspace/didChangeWatchedFiles")
                self.send({"id": event["id"], "result": None})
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
                items = self.check_session(encoding, ["pdx.toml", "src/mod.pdx"])[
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
        items = self.check_session("utf-16", ["pdx.toml", "src/mod.pdx"])["src/mod.pdx"]
        self.assertTrue(items[0]["relatedInformation"])

    def test_inline_script(self):
        script = self.root / "common/inline_scripts/fields.txt"
        script.parent.mkdir(parents=True)
        script.write_bytes(b"is_ai = maybe")
        (self.root / "src/mod.pdx").write_bytes(
            b"wrapper: scripted_trigger = { inline_script = fields }"
        )
        items = self.check_session("utf-16", ["pdx.toml", "src/mod.pdx"])["src/mod.pdx"]
        self.assertEqual(
            items[0]["relatedInformation"][0]["location"]["uri"], script.as_uri()
        )

    def test_manifest(self):
        (self.root / "pdx.toml").write_bytes(b'[rules]\nrevision = "bad"')
        self.assertTrue(self.check_session("utf-16", ["pdx.toml"])["pdx.toml"])

    def test_installed(self):
        (self.game / "common/technology").mkdir(parents=True)
        (self.game / "common/technology/test.txt").write_bytes(
            b"tech_space_science_1 = {}"
        )
        (self.game / "launcher-settings.json").write_bytes(
            b'{"version":"Test v4.6.2 (0abc)"}'
        )
        self.assertTrue(
            self.check_session("utf-16", ["pdx.toml", "src/mod.pdx"])["src/mod.pdx"]
        )


if __name__ == "__main__":
    unittest.main()

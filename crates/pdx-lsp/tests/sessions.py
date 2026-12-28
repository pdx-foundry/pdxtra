"""Run after cargo build -p pdx-cli -p pdx-lsp from the workspace root."""

import io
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


def session(env, script):
    frames = []
    for message in script:
        data = json.dumps({"jsonrpc": "2.0", **message}).encode()
        frames.append(f"Content-Length: {len(data)}\r\n\r\n".encode() + data)
    output = subprocess.check_output(
        [BIN / "pdx-lsp"], input=b"".join(frames), env=env, timeout=30
    )
    stream = io.BytesIO(output)
    replies = []
    while header := stream.readline():
        length = int(header.decode().removeprefix("Content-Length: "))
        if stream.readline() != b"\r\n":
            raise ValueError("Invalid frame")
        replies.append(json.loads(stream.read(length)))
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
                "experimental": {"pdxtraProtocolVersion": 1},
            },
        )
        self.assertEqual(shutdown, {"jsonrpc": "2.0", "id": 2, "result": None})
        status = [e["params"] for e in events if e["method"] == "pdxtra/status"]
        reduced = not self.game.exists() and "src/mod.pdx" in files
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

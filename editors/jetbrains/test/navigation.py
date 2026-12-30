"""Compare IDEA's navigation traffic to a standalone pdx-lsp on the same unsaved sources."""
import json
import os
from pathlib import Path
import subprocess
import sys

sys.path.insert(0, str(Path(__file__).resolve().parents[3] / "crates/pdx-lsp/tests"))
from sessions import send, receive


def prepare(run):
    root = run / "mod"
    partner = run / "partner"
    (partner / "common/technology").mkdir(parents=True)
    (partner / "common/technology/shared.txt").write_text("shared_tech = {}")
    (root / "pdx.toml").write_text(f'[dependencies]\npartner = {{ path = "{partner}" }}\n')
    echo = Path(__file__).resolve().parents[3] / "crates/pdx-lsp/tests/echo.pdx"
    (root / "src/mod.pdx").write_text("""country_flag = surveyed
planet_flag = surveyed
country_flag = surveyed
tech_resonance: technology = { prerequisites = { game_te } }
probe: scripted_trigger = { has_technology = shared_tech has_country_flag = surveyed }
country_event = { id = probe.1 desc = "🌍" title = title_key immediate = { country_event = { id = legacy.1 } } }
""" + echo.read_text())
    (root / "events/legacy.txt").write_text(
        'country_event = { id = legacy.1 desc = "🌍" title = title_key trigger = { has_technology = tech_resonance } }')
    (root / "interface/probe.gfx").write_text(
        'spriteTypes = { spriteType = { name = "GFX_base" } spriteType = { name = "GFX_new" parent = "GFX_base" } }')
    (root / "localisation/test_l_english.yml").write_text('\ufeffl_english:\n key:0 "Test"\n title_key:0 "Échos 🌍"\n other:0 "$key$"')
    game = run / "game"
    (game / "common/technology").mkdir(parents=True)
    (game / "launcher-settings.json").write_text('{"version":"Test v4.6.2 (0abc)"}')
    (game / "common/technology/shared.txt").write_text("shared_tech = {}")
    (game / "common/technology/game.txt").write_text("# original\n  game_tech = {}")


def request_result(server, request):
    send(server, request)
    while (reply := receive(server)).get("id") != request["id"]:
        if reply.get("method") == "client/registerCapability":
            send(server, {"id": reply["id"], "result": None})
    assert "result" in reply, reply
    return reply["result"]


def verify(run, bin_dir, plain, pls, originals):
    log = (run / "log/idea.log").read_text()
    loaded = next(line for line in log.splitlines() if "Loaded custom plugins:" in line)
    assert ("Paradox Language Support" in loaded) == pls
    for path, content in originals.items():
        assert path.read_bytes() == content, path
    assert not list((run / "mod").rglob("game.txt"))
    game = run / "game/common/technology/game.txt"
    assert game.read_text() == "# replacement\n\n  game_tech = {}"
    frames = [json.loads(line) for line in (run / "wire.jsonl").read_text().splitlines()]
    versions = []
    for sender, message in frames:
        if sender != "IDE" or not message.get("method", "").startswith("textDocument/"):
            continue
        uri = message["params"]["textDocument"]["uri"]
        assert "/mod/" in uri and (plain or uri.endswith(".pdx")), message
        if uri.endswith("/mod.pdx") and message["method"] in ("textDocument/didOpen", "textDocument/didChange"):
            versions.append(message["params"]["textDocument"]["version"])
    assert versions == [0, 1, 2, 2], versions

    # Replay the first client's project queries, before the provider replacement.
    env = dict(os.environ, HOME=str(run), STELLARIS_PATH=str(run / "game"))
    with subprocess.Popen([bin_dir / "pdx-lsp"], stdin=subprocess.PIPE, stdout=subprocess.PIPE, env=env) as server:
        methods = {"textDocument/hover", "textDocument/completion", "textDocument/definition", "textDocument/references",
                   "textDocument/documentSymbol", "workspace/symbol"}
        requests = {}
        compared = set()
        for sender, message in frames:
            method = message.get("method")
            if sender == "IDE":
                if method == "shutdown":
                    break
                if method in ("initialize", "initialized", "textDocument/didOpen", "textDocument/didChange"):
                    send(server, message)
                    if method == "textDocument/didChange":
                        # IDEA waits for full checks before navigating. A fresh server
                        # can still be loading game and mod sources at this point.
                        request_result(server, {"method": "pdxtra/waitForDiagnostics", "id": 99})
                elif method in methods:
                    requests[message["id"]] = message
            elif message.get("id") in requests and "result" in message:
                request = requests.pop(message["id"])
                if request["method"] == "textDocument/definition" and any(
                        loc.get("uri") == game.as_uri() for loc in message["result"] or []):
                    continue
                actual = request_result(server, request)
                assert actual == message["result"], (request, actual, message)
                compared.add(request["method"])
        send(server, {"method": "shutdown", "id": 999})
        send(server, {"method": "exit"})
        server.communicate(timeout=10)
        assert compared == methods, compared

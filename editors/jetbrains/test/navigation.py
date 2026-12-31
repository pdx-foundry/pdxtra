"""Compare IDEA's navigation traffic to a standalone pdx-lsp on the same unsaved sources."""
import json
import os
from pathlib import Path
import subprocess
import sys
import time

sys.path.insert(0, str(Path(__file__).resolve().parents[3] / "crates/pdx-lsp/tests"))
from sessions import decode_tokens, send, receive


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
country_event = { id = probe.2 title = "title_key" } # title_key
country_event = { id = probe.1 desc = "🌍" title = title_key immediate = { country_event = { id = legacy.1 } capital_scope = { owner = { } } } }
""" + echo.read_text() + """
country_event = { id = probe.3 title = "Text $key$" immediate = { save_event_target_as = friend event_target:friend = { } } }
""")
    (root / "events/legacy.txt").write_text(
        'country_event = { id = legacy.1 desc = "🌍" title = title_key trigger = { has_technology = tech_resonance } immediate = { capital_scope = { owner = { } } } }')
    (root / "interface/probe.gfx").write_text(
        'spriteTypes = { spriteType = { name = "GFX_base" } spriteType = { name = "GFX_new" parent = "GFX_base" } }')
    (root / "localisation/test_l_english.yml").write_text('\ufeffl_english:\n key:0 "Test"\n title_key:0 "Échos 🌍"\n other:0 "🌍 $title_key$ $key$"')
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


def apply_edits(text, changes):
    for change in changes:
        if "range" not in change:
            text = change["text"]
            continue
        lines = text.splitlines(keepends=True)
        def offset(position):
            prefix = "".join(lines[:position["line"]])
            return len(prefix.encode("utf-16-le")) + position["character"] * 2
        start = offset(change["range"]["start"])
        end = offset(change["range"]["end"])
        raw = text.encode("utf-16-le")
        text = raw[:start].decode("utf-16-le") + change["text"] + raw[end:].decode("utf-16-le")
    return text


def verify_colors(frames, plain):
    # Check the IDE's own requests against the opened buffers, including
    # unsaved documents reopened after the client restart.
    opened = {}
    pending = {}
    roles = {}
    edited = False
    for sender, message in frames:
        method = message.get("method")
        if sender == "IDE":
            if method == "initialize":
                pending.clear()
                opened.clear()
            doc = (message.get("params") or {}).get("textDocument")
            if method == "textDocument/didOpen":
                opened[doc["uri"]] = doc["text"]
            elif method == "textDocument/didChange":
                opened[doc["uri"]] = apply_edits(opened[doc["uri"]], message["params"]["contentChanges"])
            elif method == "textDocument/didClose":
                opened.pop(doc["uri"], None)
            elif method == "textDocument/semanticTokens/full" and doc["uri"] in opened:
                pending[message["id"]] = (doc["uri"], opened[doc["uri"]])
            continue
        result = message.get("result")
        if isinstance(result, dict) and "capabilities" in result:
            legend = result["capabilities"]["semanticTokensProvider"]["legend"]
        if message.get("id") not in pending or not result:
            continue
        uri, text = pending.pop(message["id"])
        tokens = decode_tokens(text, result["data"], legend)
        if "Unsaved $key$" in text:
            assert tokens.count(("key", "pdxLocalization", 0)) == 2, tokens
            edited = True
        roles[uri.split("/")[-1]] = tokens
    source = roles["mod.pdx"]
    assert ("echo_can_listen", "pdxTrigger", 1) in source and ("echo_can_listen", "pdxTrigger", 0) in source
    assert ("set_country_flag", "pdxEffect", 0) in source
    assert ("echo_heard", "pdxFlag", 1) in source
    assert ("echo_source", "pdxEventTarget", 1) in source
    assert ("owner", "pdxScopeLink", 0) in source
    assert ("from", "pdxScopeSlot", 0) in source
    assert ("FLAG", "parameter", 0) in source
    assert [t for t in source if t[0] == "title_key"] == [("title_key", "pdxLocalization", 0)]
    if plain:
        assert edited, "No semantic tokens for the unsaved translation"
        assert ("title_key", "pdxLocalization", 0) in roles["legacy.txt"]
        assert ("GFX_base", "pdxGameId", 0) in roles["probe.gfx"]
        assert ("title_key", "pdxLocalization", 0) in roles["test_l_english.yml"]
    else:
        assert set(roles) == {"mod.pdx"}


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
    # Rename replaces the navigation fixture with a pair of unsaved buffers.
    boundary = next((i for i, (sender, msg) in enumerate(frames)
                     if sender == "IDE" and msg.get("method") == "textDocument/didChange"
                     and msg["params"]["textDocument"]["uri"].endswith("/mod.pdx")
                     and msg["params"]["textDocument"]["version"] == 3), len(frames))
    verify_colors(frames[:boundary], plain)
    versions = []
    for sender, message in frames:
        if sender != "IDE" or not message.get("method", "").startswith("textDocument/"):
            continue
        uri = message["params"]["textDocument"]["uri"]
        assert "/mod/" in uri and (plain or uri.endswith(".pdx")), message
        if uri.endswith("/mod.pdx") and message["method"] in ("textDocument/didOpen", "textDocument/didChange"):
            versions.append(message["params"]["textDocument"]["version"])
    assert versions == ([0, 1, 2, 2, 3, 4] if plain else [0, 1, 2, 2]), versions

    # Replay the first client's project queries, before the provider replacement.
    env = dict(os.environ, HOME=str(run), STELLARIS_PATH=str(run / "game"))
    with subprocess.Popen([bin_dir / "pdx-lsp"], stdin=subprocess.PIPE, stdout=subprocess.PIPE, env=env) as server:
        methods = {"pdxtra/referenceRanges", "textDocument/inlayHint", "textDocument/hover", "textDocument/completion", "textDocument/definition", "textDocument/references",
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
            elif method == "pdxtra/status" and not message["params"]["reduced"]:
                # The editor can request reference ranges before the first edit.
                # Compare full-project answers with the same load stage on replay.
                request_result(server, {"method": "pdxtra/waitForDiagnostics", "id": 99})
            elif message.get("id") in requests and "result" in message:
                request = requests.pop(message["id"])
                if request["method"] == "textDocument/definition" and any(
                        loc.get("targetUri", loc.get("uri")) == game.as_uri() for loc in message["result"] or []):
                    continue
                actual = request_result(server, request)
                assert actual == message["result"], (request, actual, message)
                compared.add(request["method"])
        send(server, {"method": "shutdown", "id": 999})
        send(server, {"method": "exit"})
        server.communicate(timeout=10)
        assert compared == methods, compared


def verify_features(run, originals):
    """Include IDEA's automatic hints and semantic tokens in the client check."""
    for path, content in originals.items():
        assert path.read_bytes() == content, path
    expected = json.loads((run / "expected.json").read_text())
    actual = json.loads((run / "answers.json").read_text())
    # IDEA moves existing inlays with the edited text before requesting new
    # labels. Keep the client alive until both automatic providers respond.
    deadline = time.monotonic() + 10
    while True:
        hints, colors = automatic_results(run)
        if hints.keys() == {"colony", "country"} and colors == {"title_key", "tech_resonance_desc"}:
            break
        if time.monotonic() > deadline:
            raise TimeoutError(f"Missing edited hints or tokens: {hints}, {colors}")
        time.sleep(.1)
    actual.update(hints)
    assert actual == expected, [key for key in actual.keys() | expected if actual.get(key) != expected.get(key)]


def automatic_results(run):
    pending = {}
    hints = {}
    colors = set()
    for line in (run / "wire.jsonl").read_text().splitlines(keepends=True):
        if not line.endswith("\n"):
            continue
        sender, message = json.loads(line)
        if sender == "IDE":
            method = message.get("method")
            params = message.get("params") or {}
            doc = params.get("textDocument") or {}
            if not doc.get("uri", "").endswith(("/events.pdx", "/caller.txt")):
                continue
            if method == "textDocument/didOpen":
                text = doc["text"]
            elif method == "textDocument/didChange":
                text = apply_edits(text, params["contentChanges"])
            elif method in ("textDocument/inlayHint", "textDocument/semanticTokens/full"):
                pending[message["id"]] = (method, text)
            continue
        result = message.get("result")
        if isinstance(result, dict) and "capabilities" in result:
            legend = result["capabilities"]["semanticTokensProvider"]["legend"]
        if message.get("id") not in pending or not result:
            continue
        method, source = pending.pop(message["id"])
        changed = "root = {" in source
        if method == "textDocument/inlayHint":
            hints["country" if changed else "colony"] = [hint["label"] for hint in result]
        else:
            title = "tech_resonance_desc" if changed else "title_key"
            assert (title, "pdxLocalization", 0) in decode_tokens(source, result["data"], legend)
            colors.add(title)
    return hints, colors

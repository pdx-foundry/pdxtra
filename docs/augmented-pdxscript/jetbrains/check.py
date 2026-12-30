"""Check the probe's IDE observations and the real server's wire trace."""
import json


def expected_files(layout, plain):
    expected = {"events/legacy.txt", "interface/probe.gfx", "localisation/test_l_english.yml"} if plain else set()
    if layout == "mixed":
        expected.add("src/mod.pdx")
    return expected


def wait_for_reports(run, expected, version):
    import time

    if not expected:
        time.sleep(3)
        return
    pending = expected.copy()
    deadline = time.monotonic() + 30
    wire = run / "wire.jsonl"
    while pending:
        if time.monotonic() > deadline:
            raise TimeoutError(f"Missing diagnostics for version {version}: {pending}")
        time.sleep(.1)
        if not wire.exists():
            continue
        for line in wire.read_text().splitlines(keepends=True):
            if not line.endswith("\n"):
                continue
            sender, message = json.loads(line)
            if sender == "pdx-lsp" and message.get("method") == "textDocument/publishDiagnostics":
                params = message["params"]
                if params.get("version") == version:
                    pending.discard(params["uri"].split("/mod/")[-1])


def check(run, layout, plain, pls, production=False):
    if not __debug__:
        raise RuntimeError("Run without Python optimization to enable checks")
    paths = (run / "paths").read_text().splitlines()
    scripts = {"events/legacy.txt", "interface/probe.gfx"}
    translation = "localisation/test_l_english.yml"
    expected = expected_files(layout, plain)

    loaded = next(line for line in (run / "log/idea.log").read_text().splitlines()
                  if "Loaded custom plugins:" in line)
    assert "PDXtra attachment probe" in loaded and ("Paradox Language Support" in loaded) == pls, loaded
    types = {}
    for phase in ["open", "break", "restore"]:
        observations = (run / (phase + ".log")).read_text().splitlines()
        assert len(observations) == len(paths)
        for path, line in zip(paths, observations):
            assert line.startswith(path + " "), line
            owner, state = line.split(" dirty=")
            assert owner == types.setdefault(path, owner), line
            if pls and path in scripts | {translation}:
                assert "icu.windea.pls." in owner, line
            if phase == "break":
                assert state == "true original=false", line
            else:
                assert state.endswith("original=true"), line

    if production:
        colored = {line.split()[0] for line in (run / "tokens.log").read_text().splitlines()
                   if "source.pdxtra" in line}
        assert colored == expected - {translation} - (scripts if pls else set()), colored

    wire = run / "wire.jsonl"
    if not expected and not production:
        assert "PDXtra probe launching server" not in (run / "console").read_text()
        assert not wire.exists(), "Unexpected server start"
        return
    initialized = False
    events = {path: [] for path in expected}
    for line in wire.read_text().splitlines():
        sender, message = json.loads(line)
        method = message.get("method")
        params = message.get("params", {})
        if method == "initialize":
            options = {"plainGameFiles": plain, "workspaceIsProjectRoot": True}
            if production:
                options.update(projectFiles=True, hidesByteOrderMark=True)
            assert params["initializationOptions"] == options
            initialized = True
        elif method in ("textDocument/didOpen", "textDocument/didChange"):
            doc = params["textDocument"]
            path = doc["uri"].split("/mod/")[-1]
            assert sender == "IDE" and path in expected, line
            if method == "textDocument/didOpen":
                events[path].append(("open", doc["version"]))
            else:
                change, = params["contentChanges"]
                assert "range" in change, line
                events[path].append(("change", doc["version"], change["text"]))
        elif method == "textDocument/publishDiagnostics":
            path = params["uri"].split("/mod/")[-1]
            assert sender == "pdx-lsp" and path in expected, line
            if params.get("version") is None and events[path] in ([], [("open", 0)]):
                continue  # Disk report before didOpen.
            codes = [d["code"] for d in params["diagnostics"]]
            events[path].append(("report", params.get("version"), codes))
        elif method == "textDocument/didSave":
            raise AssertionError(line)

    assert initialized
    for path in expected:
        token, code = ('"', "malformed-localization-entry") if path == translation else ("}", "unclosed-at-eof")
        if path == "src/mod.pdx" and (run / "pin").exists():
            token, code = "y", "unknown-kind"
        assert events[path] == [
            ("open", 0), ("report", 0, []),
            ("change", 1, ""), ("report", 1, [code]),
            ("change", 2, token), ("report", 2, []),
        ], (path, events[path])

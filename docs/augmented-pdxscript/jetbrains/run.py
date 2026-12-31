"""Run a single fixture in a disposable macOS IntelliJ IDEA profile."""
import json
import os
from pathlib import Path
import shlex
import subprocess
import sys
import tempfile
import time
import zipfile

from check import check, expected_files, wait_for_reports

if (len(sys.argv) not in (4, 5) or sys.argv[2] not in ("descriptor", "mixed")
        or sys.argv[3] not in ("true", "false")):
    sys.exit("Usage: run.py IDEA.app descriptor|mixed true|false [PLS.zip]")

here = Path(__file__).resolve().parent
ide = Path(sys.argv[1]).resolve() / "Contents"
layout, plain = sys.argv[2:4]
mode = os.environ.get("PDXTRA_PLUGIN")
if mode in {"restore", "completion", "navigation", "highlight", "documentation", "completion-images"} and layout != "mixed":
    sys.exit(f"The {mode} test requires the mixed layout")
if mode in {"features", "restore", "completion", "highlight"} and plain != "true":
    sys.exit(f"The {mode} test requires plain files enabled")
run = Path(tempfile.mkdtemp(prefix="attachment-")).resolve()
print(run, flush=True)
root = run / "mod"
bin_dir = Path(os.environ.get("CARGO_TARGET_DIR", "target")).resolve() / "debug"
files = {
    "credits.txt": "Credits",
    "events/legacy.txt": "country_event = { id = legacy.1 hide_window = yes is_triggered_only = yes }",
    "interface/probe.gfx": "spriteTypes = {}",
    "localisation/test_l_english.yml": '\ufeffl_english:\n key:0 "Text"',
}
if layout == "mixed":
    files["src/mod.pdx"] = "tech_probe: technology = { weight = 1 cost = 1 area = physics tier = 1 category = { computing } }"
if mode in {"documentation", "completion-images"}:
    import struct
    files["src/mod.pdx"] = 'country_event = { id = test.1 title = "🌍" desc = "Sighted" picture = GFX_probe is_triggered_only = yes }'
    files["interface/probe.gfx"] = """spriteTypes = {
        spriteType = { name = GFX_probe texturefile = "gfx/preview.dds" }
        spriteType = { name = GFX_second texturefile = "gfx/second.dds" }
    }"""
    # Opaque 128 x 48 BGRA fixture with a distinctive color for the popup paint check.
    (root / "gfx").mkdir(parents=True)
    header = [124, 0x100f, 48, 128, 512, 0, 0] + [0] * 11
    header += [32, 0x41, 0, 32, 0xff0000, 0xff00, 0xff, 0xff000000, 0x1000, 0, 0, 0, 0]
    (root / "gfx/preview.dds").write_bytes(b"DDS " + struct.pack("<31I", *header) + b"\x61\xce\x17\xff" * (128 * 48))
    (root / "gfx/second.dds").write_bytes(b"DDS " + struct.pack("<31I", *header) + b"\x38\x51\xe5\xff" * (128 * 48))
if mode == "highlight":
    files["common/scripted_triggers/check.txt"] = "check_ready = { always = yes }"
    files["src/mod.pdx"] = "\n" + files["src/mod.pdx"] + """
country_event = {
    id = test.1
    hide_window = yes
    is_triggered_only = yes
    trigger = { check_ready = yes game_ready = yes }
}"""
    # The probe makes these definitions available after the initial reduced check.
    game = run / "pending-game"
    (game / "common/scripted_triggers").mkdir(parents=True)
    (game / "launcher-settings.json").write_text('{"version":"Test v4.6.2 (0abc)"}')
    (game / "common/scripted_triggers/probe.txt").write_text("game_ready = { always = yes }")
for name, text in files.items():
    path = root / name
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(text + "\n")
(root / "descriptor.mod").write_text('name = "Probe"\n')
subprocess.run([bin_dir / "pdx", "build", "--project", root, "--reduced"], check=True)
plugin = here.parents[2] / "editors/jetbrains"
navigation = mode == "navigation"
lifecycle = mode == "lifecycle"
features = mode == "features"
restore_tabs = mode == "restore"
syntax = mode == "syntax"
probe = {"features": "navigation", "navigation": "navigation", "lifecycle": "lifecycle",
         "syntax": "syntax", "completion": "completion", "highlight": "highlight",
         "documentation": "documentation", "completion-images": "documentation"}.get(mode)
if mode not in (None, "1", "restore") and probe is None:
    sys.exit(f"Unknown PDXTRA_PLUGIN test mode {mode}")
if syntax:
    sys.path.insert(0, str(plugin / "test"))
    from syntax import prepare_syntax, check_formatting
    prepare_syntax(run)
if mode in {"features", "restore", "completion"}:
    if not __debug__:
        sys.exit("Run without Python optimization to enable checks")
    sys.path.insert(0, str(plugin.parent / "test"))
    from project import prepare
    files = prepare(run, layout)
if navigation:
    sys.path.insert(0, str(plugin / "test"))
    from navigation import prepare, verify
    prepare(run)
paths = ["out/events/legacy.txt", *files]
(run / "paths").write_text("\n".join(paths))
originals = {root / name: (root / name).read_bytes() for name in paths}

plugins = run / "plugins"
plugins.mkdir()
if len(sys.argv) == 5:
    with zipfile.ZipFile(sys.argv[4]) as archive:
        archive.extractall(plugins)
extra = ["--" + probe] if probe else []
if lifecycle:
    sys.path.insert(0, str(plugin / "test"))
    from rules import serve
    rules_env = serve(run)
    incompatible = run / "incompatible"
    incompatible.write_text("#!/bin/sh\nexec " + shlex.join([sys.executable, str(plugin / "test/incompatible.py")]) + "\n")
    incompatible.chmod(0o755)
relay = run / ("local" if lifecycle else "server")
relay.write_text("#!/bin/sh\nexec " + " ".join(shlex.quote(str(arg)) for arg in
    [sys.executable, here / "tap.py", bin_dir / "pdx-lsp", run / "wire.jsonl"]) + "\n")
relay.chmod(0o755)
if lifecycle:
    from servers import serve_download
    extra.extend(["--servers", serve_download(run, relay.read_bytes())])
    explicit = {path: path.read_bytes() for path in (relay, incompatible)}
subprocess.run([sys.executable, plugin / "build.py", ide, plugins, *extra], check=True)
(root / ".idea").mkdir()
project_id = '<component name="ProjectId" id="PDXtraProbe" />' if restore_tabs else ""
(root / ".idea/workspace.xml").write_text(f"""
<project version="4">
  {project_id}
  <component name="PropertiesComponent"><![CDATA[{{"keyToString": {{
    "pdxtra.plain": "{plain}"
  }}}}]]></component>
</project>
""")
classes = run / "classes"
subprocess.run([ide / "jbr/Contents/Home/bin/javac", "-proc:none", "-cp", ide / "lib/*",
                "-d", classes, here / "Probe.java"], check=True)
with zipfile.ZipFile(plugins / "probe.jar", "w") as jar:
    jar.write(here / "plugin.xml", "META-INF/plugin.xml")
    for path in classes.rglob("*.class"):
        jar.write(path, path.relative_to(classes))

options = run / "idea.vmoptions"
options.write_text((ide / "bin/idea.vmoptions").read_text() + f"""
-Dide.experimental.ui.onboarding=false
-Didea.config.path={run}/config
-Didea.system.path={run}/system
-Didea.plugins.path={plugins}
-Didea.log.path={run}/log
-Dprobe.run={run}
-Dprobe.plain={plain}
-Dprobe.mode={mode}
""")
(run / "config/options").mkdir(parents=True)
if mode == "completion-images":
    (run / "config/options/editor.xml").write_text("""
<application>
  <component name="CodeInsightSettings">
    <option name="AUTO_POPUP_JAVADOC_INFO" value="true" />
    <option name="JAVADOC_INFO_DELAY" value="250" />
  </component>
</application>
""")
(run / "config/options/trusted-paths.xml").write_text(f"""
<application>
  <component name="Trusted.Paths">
    <option name="TRUSTED_PROJECT_PATHS">
      <map><entry key="{root}" value="true" /></map>
    </option>
  </component>
</application>
""")
if restore_tabs:
    # Restored tabs open before Probe.runActivity can set the server path.
    properties = json.dumps({"keyToString": {"pdxtra.serverPath": str(relay)}})
    (run / "config/options/other.xml").write_text(
        f'<application><component name="PropertyService"><![CDATA[{properties}]]></component></application>')
    restored = [name for name in files if name.endswith(".pdx")]
    tabs = "".join(
        f'<file current-in-tab="{str(i == 0).lower()}"><entry file="file://$PROJECT_DIR$/{name}">'
        '<provider editor-type-id="text-editor" selected="true"/></entry></file>'
        for i, name in enumerate(restored))
    (run / "config/workspace").mkdir()
    (run / "config/workspace/PDXtraProbe.xml").write_text(
        f'<project version="4"><component name="FileEditorManager"><leaf>{tabs}</leaf></component></project>')
with (run / "console").open("w") as log:
    app = subprocess.Popen([ide / "MacOS/idea", root], env=dict(os.environ, IDEA_VM_OPTIONS=str(options), **(rules_env if lifecycle else {})),
                           stdout=log, stderr=log)
try:
    if restore_tabs:
        wait_for_reports(run, set(restored), 0)
        messages = [json.loads(line)[1] for line in (run / "wire.jsonl").read_text().splitlines(keepends=True)
                    if line.endswith("\n")]
        assert sum(message.get("method") == "initialize" for message in messages) == 1
    expected = expected_files(layout, plain == "true")
    if features or mode == "completion":
        expected = set(files)
    if mode == "highlight":
        expected.add("common/scripted_triggers/check.txt")
    phases = ["open", "break", "restore"]
    if restore_tabs or syntax:
        phases = []
    elif probe and not lifecycle:
        phases = ["open"]
    for version, phase in enumerate(phases):
        (run / phase).touch()
        result = run / (phase + ".log")
        deadline = time.monotonic() + 100
        while not result.exists():
            if app.poll() is not None or time.monotonic() > deadline:
                raise RuntimeError(f"Check {run}/console and log/idea.log")
            time.sleep(.2)
        print(result.read_text(), flush=True)
        wait_for_reports(run, expected, version)
        for path, content in originals.items():
            if path.read_bytes() != content:
                raise RuntimeError(f"IDE saved {path}")
    if probe:
        if lifecycle:
            check(run, layout, plain == "true", len(sys.argv) == 5)
        (run / "exercise").touch()
        deadline = time.monotonic() + 35
        while not (run / "exercised").exists():
            if app.poll() is not None or time.monotonic() > deadline or (run / "unexpected").exists():
                if (run / "unexpected").exists():
                    raise RuntimeError((run / "unexpected").read_text())
                raise RuntimeError(f"Check {run}/status and log/idea.log")
            time.sleep(.2)
        assert not (run / "unexpected").exists()
        if syntax or mode == "highlight":
            print((run / "status").read_text())
        if mode == "highlight":
            methods = [json.loads(line)[1].get("method") for line in (run / "wire.jsonl").read_text().splitlines(keepends=True)
                       if line.endswith("\n")]
            if "workspace/semanticTokens/refresh" in methods:
                raise AssertionError("The server cleared the editor's semantic colors")
        if features:
            sys.path.insert(0, str(plugin / "test"))
            from navigation import verify_features
            verify_features(run, originals)
        if lifecycle:
            assert all(path.read_bytes() == original for path, original in explicit.items())
            ambiguous = set()
            for line in (run / "wire.jsonl").read_text().splitlines():
                sender, message = json.loads(line)
                if message.get("method") == "textDocument/publishDiagnostics":
                    report = message["params"]
                    if any(d["code"] == "unknown-field" and "choicz" in d["message"] for d in report["diagnostics"]):
                        ambiguous.add(report["uri"].split("/mod/")[-1])
            assert ambiguous == {"src/mod.pdx", "common/custom/test.txt"}, ambiguous
    if not lifecycle:
        log = (run / "log/idea.log").read_text()
        for message in ("Range must be inside element being annotated", "UnhandledException: Request cancelled"):
            if message in log:
                raise AssertionError(message)
finally:
    app.terminate()
    app.wait(timeout=30)

if navigation:
    verify(run, bin_dir, plain == "true", len(sys.argv) == 5, originals)
elif syntax:
    check_formatting(run)
elif not probe and not restore_tabs:
    check(run, layout, plain == "true", len(sys.argv) == 5)
print("PASS", layout, plain, "with PLS" if len(sys.argv) == 5 else "without PLS")

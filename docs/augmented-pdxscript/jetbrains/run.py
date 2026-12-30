"""Run a single fixture in a disposable macOS IntelliJ IDEA profile."""
import json
import os
from pathlib import Path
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
for name, text in files.items():
    path = root / name
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(text + "\n")
(root / "descriptor.mod").write_text('name = "Probe"\n')
subprocess.run([bin_dir / "pdx", "build", "--project", root, "--reduced"], check=True)
plugin = here.parents[2] / "editors/jetbrains"
mode = os.environ.get("PDXTRA_PLUGIN")
navigation = mode == "navigation"
lifecycle = mode == "lifecycle"
features = mode == "features"
production = mode in ("1", "lifecycle", "navigation", "features")
if features:
    if not __debug__:
        sys.exit("Run without Python optimization to enable checks")
    sys.path.insert(0, str(plugin.parent / "test"))
    from project import prepare
    if plain != "true":
        sys.exit("The features test requires plain files enabled")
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
if production:
    import shlex
    extra = ["--" + mode] if lifecycle or navigation else []
    if features:
        extra.append("--navigation")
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
    (root / ".idea/workspace.xml").write_text(f"""
<project version="4">
  <component name="PropertiesComponent"><![CDATA[{{"keyToString": {{
    "pdxtra.plain": "{plain}"
  }}}}]]></component>
</project>
""")
classes = run / "classes"
subprocess.run([ide / "jbr/Contents/Home/bin/javac", "-proc:none", "-cp", ide / "lib/*",
                "-d", classes, here / "Probe.java"], check=True)
with zipfile.ZipFile(plugins / "probe.jar", "w") as jar:
    xml = (here / "plugin.xml").read_text()
    if production:
        xml = xml.replace('<platform.lsp.integrationProvider implementation="probe.Probe"/>', '')
    jar.writestr("META-INF/plugin.xml", xml)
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
-Dprobe.python={sys.executable}
-Dprobe.tap={here}/tap.py
-Dprobe.server={bin_dir}/pdx-lsp
-Dprobe.plain={plain}
""")
(run / "config/options").mkdir(parents=True)
(run / "config/options/trusted-paths.xml").write_text(f"""
<application>
  <component name="Trusted.Paths">
    <option name="TRUSTED_PROJECT_PATHS">
      <map><entry key="{root}" value="true" /></map>
    </option>
  </component>
</application>
""")
with (run / "console").open("w") as log:
    app = subprocess.Popen([ide / "MacOS/idea", root], env=dict(os.environ, IDEA_VM_OPTIONS=str(options), **(rules_env if lifecycle else {})),
                           stdout=log, stderr=log)
try:
    expected = expected_files(layout, plain == "true")
    if features:
        expected = set(files)
    phases = ["open"] if navigation or features else ["open", "break", "restore"]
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
    if lifecycle or navigation or features:
        if lifecycle:
            check(run, layout, plain == "true", len(sys.argv) == 5, production)
        (run / "exercise").touch()
        deadline = time.monotonic() + 35
        while not (run / "exercised").exists():
            if app.poll() is not None or time.monotonic() > deadline or (run / "unexpected").exists():
                raise RuntimeError(f"Check {run}/status and log/idea.log")
            time.sleep(.2)
        assert not (run / "unexpected").exists()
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
finally:
    app.terminate()
    app.wait(timeout=30)

if navigation:
    verify(run, bin_dir, plain == "true", len(sys.argv) == 5, originals)
elif not lifecycle and not features:
    check(run, layout, plain == "true", len(sys.argv) == 5, production)
print("PASS", layout, plain, "with PLS" if len(sys.argv) == 5 else "without PLS")

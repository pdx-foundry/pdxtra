"""Compile against the target IDE. Pass its Contents directory and a plugin directory."""
import argparse
import json
from pathlib import Path
import re
import subprocess
import tempfile
from urllib.parse import urlsplit
from xml.etree import ElementTree
import zipfile

here = Path(__file__).resolve().parent
parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("ide", type=Path)
parser.add_argument("plugins", type=Path)
parser.add_argument("--servers", type=Path, help="Trusted release URLs and SHA-256 hashes")
parser.add_argument("--lifecycle", action="store_true")
parser.add_argument("--navigation", action="store_true")
args = parser.parse_args()
ide, plugins = args.ide, args.plugins
sources = sorted((here / "src").glob("*.java"))
xml = (here / "plugin.xml").read_text()
if args.lifecycle:
    # Exercise a plugin release different from the installed server.
    xml = xml.replace("<version>0.1.0</version>", "<version>1.3.0</version>")
    sources.append(here / "test/Lifecycle.java")
    xml = xml.replace("</extensions>", '<postStartupActivity implementation="pdxtra.Lifecycle"/></extensions>')
if args.navigation:
    sources.append(here / "test/NavigationProbe.java")
    xml = xml.replace("</extensions>", '<postStartupActivity implementation="pdxtra.NavigationProbe"/></extensions>')
if args.servers:
    release = json.loads(args.servers.read_text())
    if release["version"] != ElementTree.fromstring(xml).findtext("version"):
        parser.error("Server release must match the plugin version")
    for target in ("macos-arm64", "windows-x64"):
        entry = release[target]
        url = urlsplit(entry["url"])
        if not url.hostname or not (url.scheme == "https" or
                (url.scheme == "http" and url.hostname == "127.0.0.1")):
            parser.error(f"Expected an HTTPS server URL for {target}")
        compatible = entry.setdefault("compatible", [])
        if not isinstance(compatible, list) or entry["sha256"] in compatible:
            parser.error(f"Expected hashes of earlier releases for {target}")
        for digest in [entry["sha256"], *compatible]:
            if not re.fullmatch("[a-f0-9]{64}", digest):
                parser.error(f"Invalid SHA-256 for {target}")

plugin = plugins / "pdxtra"
lib = plugin / "lib"
lib.mkdir(parents=True, exist_ok=True)
textmate = ide / "plugins/textmate-plugin/lib"
classpath = [ide / "lib", textmate, textmate / "modules"]
with tempfile.TemporaryDirectory() as tmp:
    subprocess.run([ide / "jbr/Contents/Home/bin/javac", "-proc:none", "-cp",
                    ":".join(str(p / "*") for p in classpath),
                    "-d", tmp, *sources], check=True)
    with zipfile.ZipFile(lib / "pdxtra.jar", "w") as jar:
        jar.writestr("META-INF/plugin.xml", xml)
        if args.servers:
            jar.writestr("pdxtra/servers.json", json.dumps(release))
        for name in ("pdx.svg", "pdx_dark.svg"):
            jar.write(here.parent / "icons" / name, "icons/" + name)
        for path in Path(tmp).rglob("*.class"):
            jar.write(path, path.relative_to(tmp))

# A private extension lets us request the grammar without claiming any file types.
bundle = plugin / "grammar"
bundle.mkdir(exist_ok=True)
grammar = json.loads((here.parent / "syntaxes/pdxtra.tmLanguage.json").read_text())
extension = "pdxtra-syntax"
grammar["fileTypes"] = [extension]
(bundle / "pdxtra.tmLanguage.json").write_text(json.dumps(grammar))
(bundle / "package.json").write_text(json.dumps({"name": "pdxtra", "contributes": {
    "languages": [{"id": "pdxtra", "extensions": ["." + extension]}],
    "grammars": [{"language": "pdxtra", "scopeName": grammar["scopeName"],
                  "path": "./pdxtra.tmLanguage.json"}]
}}))

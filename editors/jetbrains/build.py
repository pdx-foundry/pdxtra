"""Compile against the target IDE. Pass its Contents directory and a plugin directory."""
import json
from pathlib import Path
import subprocess
import sys
import tempfile
import zipfile

here = Path(__file__).resolve().parent
ide, plugins = map(Path, sys.argv[1:3])
sources = sorted((here / "src").glob("*.java"))
xml = (here / "plugin.xml").read_text()
if sys.argv[3:] == ["--lifecycle"]:
    # Exercise a plugin release different from the installed server.
    xml = xml.replace("<version>0.1.0</version>", "<version>1.3.0</version>")
    sources.append(here / "test/Lifecycle.java")
    xml = xml.replace("</extensions>", '<postStartupActivity implementation="pdxtra.Lifecycle"/></extensions>')
if sys.argv[3:] == ["--navigation"]:
    sources.append(here / "test/NavigationProbe.java")
    xml = xml.replace("</extensions>", '<postStartupActivity implementation="pdxtra.NavigationProbe"/></extensions>')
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

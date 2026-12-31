"""Compile against the target IDE. Pass its Contents directory and a plugin directory."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile
from urllib.parse import urlsplit
from urllib.request import urlopen
from xml.etree import ElementTree
import zipfile

here = Path(__file__).resolve().parent


def image_libraries():
    """Fetch the pinned ImageIO readers once, outside the installed plugin."""
    cache = here.parents[1] / "target/jetbrains-deps"
    cache.mkdir(parents=True, exist_ok=True)
    for line in (here / "imageio.sha256").read_text().splitlines():
        digest, name = line.split()
        artifact, version = name.removesuffix(".jar").rsplit("-", 1)
        group = artifact.split("-")[0]
        path = cache / name
        if not path.exists():
            url = f"https://repo.maven.apache.org/maven2/com/twelvemonkeys/{group}/{artifact}/{version}/{name}"
            with urlopen(url, timeout=30) as response:
                data = response.read()
            if hashlib.sha256(data).hexdigest() != digest:
                sys.exit(f"Incorrect checksum for {url}")
            path.write_bytes(data)
        if hashlib.sha256(path.read_bytes()).hexdigest() != digest:
            sys.exit(f"Incorrect checksum for {path}")
        yield path


parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("ide", type=Path)
parser.add_argument("plugins", type=Path)
parser.add_argument("--servers", type=Path, help="Trusted release URLs and SHA-256 hashes")
parser.add_argument("--zip", action="store_true", help="Also write an installable pdxtra.zip")
tests = parser.add_mutually_exclusive_group()
for flag, probe in (("lifecycle", "Lifecycle"), ("navigation", "NavigationProbe"), ("highlight", "HighlightProbe"),
                    ("syntax", "SyntaxProbe"), ("completion", "CompletionProbe"), ("documentation", "DocumentationProbe")):
    tests.add_argument("--" + flag, action="store_const", dest="probe", const=probe)
args = parser.parse_args()
if args.probe and args.zip:
    parser.error("Test probes cannot be packaged for installation")
ide, plugins = args.ide, args.plugins
sources = sorted((here / "src").glob("*.java"))
xml = (here / "plugin.xml").read_text()
if args.probe == "Lifecycle":
    # Exercise a plugin release different from the installed server.
    xml = xml.replace("<version>0.1.0</version>", "<version>1.3.0</version>")
if args.probe:
    sources.append(here / f"test/{args.probe}.java")
    xml = xml.replace("</extensions>", f'<postStartupActivity implementation="pdxtra.{args.probe}"/></extensions>', 1)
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
libraries = list(image_libraries())
with tempfile.TemporaryDirectory() as tmp:
    subprocess.run([ide / "jbr/Contents/Home/bin/javac", "-proc:none", "-cp",
                    os.pathsep.join(map(str, [ide / "lib/*", *libraries])),
                    "-d", tmp, *sources], check=True)
    with zipfile.ZipFile(lib / "pdxtra.jar", "w") as jar:
        jar.writestr("META-INF/plugin.xml", xml)
        jar.write(here / "TwelveMonkeys-LICENSE.txt", "META-INF/TwelveMonkeys-LICENSE.txt")
        if args.servers:
            jar.writestr("pdxtra/servers.json", json.dumps(release))
        for name in ("pdx.svg", "pdx_dark.svg"):
            jar.write(here.parent / "icons" / name, "icons/" + name)
        for path in Path(tmp).rglob("*.class"):
            jar.write(path, path.relative_to(tmp))
for library in libraries:
    (lib / library.name).write_bytes(library.read_bytes())
if args.zip:
    with zipfile.ZipFile(plugins / "pdxtra.zip", "w", zipfile.ZIP_DEFLATED) as archive:
        archive.write(lib / "pdxtra.jar", "pdxtra/lib/pdxtra.jar")
        for library in libraries:
            archive.write(lib / library.name, "pdxtra/lib/" + library.name)

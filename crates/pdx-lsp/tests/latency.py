"""Measure stdio edit-to-publication latency with a release build of pdx-lsp."""

import argparse
import json
import os
from pathlib import Path
from statistics import median
import subprocess
import tempfile
from time import perf_counter

SERVER = Path(os.environ.get("CARGO_TARGET_DIR", "target")).resolve() / "release/pdx-lsp"
TECH = "tech_probe: technology = { area = physics tier = 1 category = { computing } cost = 2000 weight = 10 prerequisites = { tech_missing_probe } }"


def measure(root, repeats):
    process = subprocess.Popen([SERVER], stdin=subprocess.PIPE, stdout=subprocess.PIPE)

    def send(method, params, **extra):
        data = json.dumps(dict(jsonrpc="2.0", method=method, params=params, **extra)).encode()
        process.stdin.write(f"Content-Length: {len(data)}\r\n\r\n".encode() + data)
        process.stdin.flush()

    def receive():
        header = process.stdout.readline()
        if not header:
            raise RuntimeError(f"Server exited with {process.wait()}")
        size = int(header.decode().removeprefix("Content-Length: "))
        assert process.stdout.readline() == b"\r\n"
        message = json.loads(process.stdout.read(size))
        if message.get("method") == "window/showMessage":
            raise RuntimeError(message["params"]["message"])
        return message

    try:
        uri = (root / "src/mod.pdx").as_uri()
        print(root.name, flush=True)
        start = perf_counter()
        send("initialize", {"rootUri": root.as_uri(), "capabilities": {}}, id=1)
        initialized = receive()
        assert initialized["id"] == 1
        print(f"initialize {(perf_counter() - start) * 1000:.1f} ms", flush=True)
        send("initialized", {})
        send("textDocument/didOpen", {"textDocument": dict(uri=uri, version=1, languageId="pdx", text=TECH)})
        send("pdxtra/waitForDiagnostics", {}, id=2)
        full = False
        while (message := receive()).get("id") != 2:
            if message.get("method") == "pdxtra/status":
                full = not message["params"]["reduced"]
                print(f"{perf_counter() - start:.3f} s {message['params']}", flush=True)
        if "error" in message or not full:
            raise RuntimeError("Full checks unavailable. Check the project and Stellaris installation.")
        print(f"startup {perf_counter() - start:.3f} s", flush=True)
        samples = []
        for version in range(2, repeats + 2):
            text = TECH.replace("2000", str(2000 + version))
            start = perf_counter()
            send("textDocument/didChange", {"textDocument": dict(uri=uri, version=version),
                                            "contentChanges": [{"text": text}]})
            while True:
                message = receive()
                if message.get("method") == "textDocument/publishDiagnostics":
                    report = message["params"]
                    if report["uri"] == uri and report.get("version") == version:
                        break
            samples.append((perf_counter() - start) * 1000)
            print(f"edit {version}: {samples[-1]:.1f} ms", flush=True)
        print(f"median {median(samples):.1f} ms", flush=True)
        send("shutdown", None, id=3)
        send("exit", None)
        process.communicate(timeout=10)
        assert process.returncode == 0
    finally:
        if process.poll() is None:
            process.kill()
            process.wait()


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("project", type=Path, help="Gigastructural Engineering project root")
    parser.add_argument("--repeats", type=int, default=5)
    args = parser.parse_args()
    with tempfile.TemporaryDirectory() as temp:
        small = Path(temp).resolve() / "small"
        (small / "src").mkdir(parents=True)
        (small / "src/mod.pdx").write_text(TECH)
        (small / "pdx.toml").write_text("")
        directory = small / "common/technology"
        directory.mkdir(parents=True)
        for i in range(48):
            (directory / f"{i}.txt").write_text(f"tech_fixture_{i} = {{ }}")
        measure(small, args.repeats)
        measure(args.project.resolve(), args.repeats)
        dependency = Path(temp) / "dependency"
        (dependency / "src").mkdir(parents=True)
        (dependency / "src/mod.pdx").write_text(TECH)
        path = json.dumps(str(args.project.resolve()))
        (dependency / "pdx.toml").write_text(f"[dependencies]\ngiga = {{ path = {path} }}")
        measure(dependency, 1)

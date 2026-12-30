"""Controlled server releases for the disposable IDEA lifecycle test."""
from hashlib import sha256
from http.server import BaseHTTPRequestHandler, HTTPServer
import json
from threading import Thread


def serve_download(run, executable):
    previous = executable + b"# previous release\n"
    digest = sha256(previous).hexdigest()
    cached = run / "config/pdxtra/servers/macos-arm64" / digest / "pdx-lsp"
    cached.parent.mkdir(parents=True)
    cached.write_bytes(previous)
    cached.chmod(0o700)

    class Download(BaseHTTPRequestHandler):
        def do_GET(self):
            if self.path != "/mac" or not (run / "consent").exists() or (run / "downloaded").exists():
                (run / "unexpected").touch()
                self.send_error(404)
                return
            if not (run / "exercise").exists():
                self.send_error(503)
                return
            (run / "downloaded").touch()
            self.send_response(200)
            self.send_header("Content-Length", str(len(executable)))
            self.end_headers()
            self.wfile.write(executable)

    server = HTTPServer(("127.0.0.1", 0), Download)
    Thread(target=server.serve_forever, daemon=True).start()
    base = f"http://127.0.0.1:{server.server_port}"
    manifest = run / "servers.json"
    manifest.write_text(json.dumps({
        "version": "1.3.0",
        "macos-arm64": {"url": base + "/mac", "sha256": sha256(executable).hexdigest(), "compatible": [digest]},
        "windows-x64": {"url": base + "/win", "sha256": sha256(b"windows").hexdigest()},
    }))
    return manifest

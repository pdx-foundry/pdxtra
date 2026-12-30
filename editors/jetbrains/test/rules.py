"""Serve one test revision to the isolated IDE process."""
from http.server import BaseHTTPRequestHandler, HTTPServer
import io
import tarfile
from threading import Thread


def serve(run):
    pin = "9296c55fd21ec9535fdddc3b02cb47a5be4406fc"
    (run / "pin").write_text(pin)
    data = io.BytesIO()
    with tarfile.open(fileobj=data, mode="w:gz") as archive:
        for name, content in [
            ("config/nested/test.cwt", b"types = { type[custom] = { path = game/common/custom } }\ncustom = { enabled = yes choice = bool choicx = bool }"),
            ("script-docs/v4.6.0/effects.log", b"test"),
        ]:
            entry = tarfile.TarInfo(f"cwtools-stellaris-config-{pin}/{name}")
            entry.size = len(content)
            archive.addfile(entry, io.BytesIO(content))

    class Rules(BaseHTTPRequestHandler):
        def do_GET(self):
            if self.path != f"/rules/{pin}" or not (run / "approved").exists():
                (run / "unexpected").touch()
                self.send_error(404)
                return
            self.send_response(200)
            self.send_header("Content-Length", str(len(data.getvalue())))
            self.end_headers()
            self.wfile.write(data.getvalue())

    server = HTTPServer(("127.0.0.1", 0), Rules)
    Thread(target=server.serve_forever, daemon=True).start()
    return dict(PDX_RULES_DIR=str(run / "rules"), PDX_RULES_URL=f"http://127.0.0.1:{server.server_port}/rules")


if __name__ == "__main__":
    import json
    from pathlib import Path
    import sys

    print(json.dumps(serve(Path(sys.argv[1]))), flush=True)
    sys.stdin.read()  # Stop when the VS Code test closes its pipe.

"""A different release with an unsupported protocol. Record any document traffic."""
import json
from pathlib import Path
import sys

stream = sys.stdin.buffer
while header := stream.readline():
    length = int(header.split(b":")[1])
    while stream.readline().strip():
        pass
    request = json.loads(stream.read(length))
    method = request.get("method", "")
    if method == "initialized" or method.startswith("textDocument/"):
        Path("../unexpected").touch()
    if method == "exit":
        break
    if "id" not in request:
        continue
    result = None
    if method == "initialize":
        result = {"serverInfo": {"name": "fixture", "version": "9.8.7"},
                  "capabilities": {"textDocumentSync": 2, "experimental": {
                      "pdxtraProtocolVersion": 9, "projectFiles": True, "workspaceIsProjectRoot": True}}}
    data = json.dumps({"jsonrpc": "2.0", "id": request["id"], "result": result}).encode()
    sys.stdout.buffer.write(f"Content-Length: {len(data)}\r\n\r\n".encode() + data)
    sys.stdout.buffer.flush()

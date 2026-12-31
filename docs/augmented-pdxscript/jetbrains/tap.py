"""Relay LSP frames unchanged. Log each direction before forwarding."""
import json
import os
import subprocess
import sys
import threading

server, trace = sys.argv[1:]
trace_lock = threading.Lock()
env = dict(os.environ, HOME=os.getcwd(), STELLARIS_PATH=os.path.abspath("../game"))
process = subprocess.Popen([server], env=env, stdin=subprocess.PIPE, stdout=subprocess.PIPE)


def relay(source, target, sender):
    with open(trace, "a") as log:
        while header := source.readline():
            headers = [header]
            while headers[-1].strip():
                headers.append(source.readline())
            length = next(int(line.split(b":")[1]) for line in headers
                          if line.lower().startswith(b"content-length:"))
            body = source.read(length)
            with trace_lock:
                print(json.dumps([sender, json.loads(body)]), file=log, flush=True)
            target.write(b"".join(headers) + body)
            target.flush()
    target.close()


threading.Thread(target=relay, args=(sys.stdin.buffer, process.stdin, "IDE"), daemon=True).start()
relay(process.stdout, sys.stdout.buffer, "pdx-lsp")
sys.exit(process.wait())

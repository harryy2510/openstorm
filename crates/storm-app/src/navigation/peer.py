#!/usr/bin/env python3
"""Record real navigation requests and return a member location in UTF-16."""
import json
from pathlib import Path
import signal
import sys

stream = sys.stdin.buffer
signal.alarm(30)
while line := stream.readline():
    length = int(line.split(b":")[1])
    while stream.readline().strip():
        pass
    message = json.loads(stream.read(length))
    method = message["method"]
    if method == "exit":
        break
    if "id" not in message:
        continue
    result = None
    if method == "initialize":
        result = {"capabilities": {"positionEncoding": "utf-16", "textDocumentSync": 1}}
    elif method in ("textDocument/definition", "textDocument/references"):
        params = message["params"]
        with Path("requests").open("a") as log:
            print(method, params["position"]["line"], params["position"]["character"], file=log)
        start = {"line": 0, "character": 9}
        end = {"line": 0, "character": 15}
        location = {"uri": params["textDocument"]["uri"], "range": {"start": start, "end": end}}
        result = [] if Path("empty").exists() else [location]
    body = json.dumps({"jsonrpc": "2.0", "id": message["id"], "result": result}).encode()
    sys.stdout.buffer.write(f"Content-Length: {len(body)}\r\n\r\n".encode() + body)
    sys.stdout.buffer.flush()

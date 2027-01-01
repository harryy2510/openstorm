#!/usr/bin/env python3
"""Supply a UTF-16 replacement and defer the import until resolve."""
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
    elif method == "textDocument/completion":
        end = message["params"]["position"]
        start = dict(end, character=end["character"] - 3)
        result = [{
            "label": "serialize",
            "data": "provider",
            "textEdit": {"range": {"start": start, "end": end}, "newText": "serialize"},
        }]
    elif method == "completionItem/resolve":
        result = message["params"]
        with Path("resolves").open("a") as log:
            print(result["data"], file=log)
        zero = {"line": 0, "character": 0}
        result["additionalTextEdits"] = [{
            "range": {"start": zero, "end": zero},
            "newText": "import { serialize } from './provider';\n",
        }]
    body = json.dumps({"jsonrpc": "2.0", "id": message["id"], "result": result}).encode()
    sys.stdout.buffer.write(f"Content-Length: {len(body)}\r\n\r\n".encode() + body)
    sys.stdout.buffer.flush()

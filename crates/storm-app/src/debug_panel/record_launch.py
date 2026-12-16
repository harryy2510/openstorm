"""Record the actual launch request from the mounted Debug panel."""

import json
from pathlib import Path
import sys


def send(**fields):
    global seq
    seq += 1
    data = json.dumps(dict(seq=seq, **fields)).encode()
    sys.stdout.buffer.write(f"Content-Length: {len(data)}\r\n\r\n".encode() + data)
    sys.stdout.buffer.flush()


seq = 0
while True:
    length = int(sys.stdin.buffer.readline().split(b":", 1)[1])
    assert sys.stdin.buffer.readline() == b"\r\n"
    request = json.loads(sys.stdin.buffer.read(length))
    command = request["command"]
    send(type="response", command=command, request_seq=request["seq"], success=True, body={})
    if command == "initialize":
        send(type="event", event="initialized")
    elif command == "launch":
        args = request["arguments"]
        fields = [args["type"], args["runtimeExecutable"]]
        if args["type"] == "pwa-chrome":
            fields.extend([args["url"], json.dumps(args["runtimeArgs"])])
        else:
            fields.append(args["program"])
        Path("launch").write_text("\n".join(fields))
        send(type="event", event="output", body={"output": "recorded"})
    elif command == "disconnect":
        break

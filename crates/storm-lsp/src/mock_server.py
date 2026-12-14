"""A deterministic stdio peer for transport tests."""

import json
import sys


def receive():
    header = sys.stdin.buffer.readline()
    if not header:
        return None
    size = int(header.partition(b":")[2])
    assert sys.stdin.buffer.readline() == b"\r\n"
    return json.loads(sys.stdin.buffer.read(size))


def send(message):
    body = json.dumps({"jsonrpc": "2.0", **message}).encode()
    sys.stdout.buffer.write(f"Content-Length: {len(body)}\r\n\r\n".encode() + body)
    sys.stdout.buffer.flush()


parked = None
document_events = []
while (message := receive()) is not None:
    match message.get("method"):
        case "initialize":
            send({"id": message["id"], "result": {"capabilities": {
                "positionEncoding": "utf-16",
                "textDocumentSync": {"openClose": True, "change": 2},
            }}})
        case "initialized":
            pass
        case "textDocument/didOpen" | "textDocument/didChange" | "textDocument/didClose":
            document_events.append(message)
        case "test/documentEvents":
            send({"id": message["id"], "result": document_events})
        case "test/defer":
            assert parked is None
            parked = message
        case "$/cancelRequest":
            assert parked is not None
            assert message["params"]["id"] == parked["id"]
            parked = None
            send({"method": "test/cancelled", "params": message["params"]})
        case "test/reverse":
            assert parked is not None
            send({"id": message["id"], "result": message["params"]})
            send({"id": parked["id"], "result": parked["params"]})
            parked = None
        case "test/malformed":
            sys.stdout.buffer.write(b"Content-Length: 1\r\n\r\n{")
            sys.stdout.buffer.flush()
        case "test/exit":
            sys.exit(22)
        case "shutdown":
            assert "params" not in message
            send({"id": message["id"], "result": None})
        case "exit":
            sys.exit(0)
        case _:
            raise AssertionError(message)

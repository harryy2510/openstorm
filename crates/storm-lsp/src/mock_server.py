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


def log(number):
    send({"method": "window/logMessage", "params": {"type": 3, "message": str(number)}})


initializations = 0
hovers = 0
parked = None
document_events = []
while (message := receive()) is not None:
    match message.get("method"):
        case "initialize":
            initializations += 1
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
        case "test/burst":
            count = message["params"]
            if count == "overflow":
                for number in range(32):
                    log(number)
                send({"method": "test/important"})
                continue
            assert parked is not None
            if count == "mixed":
                send({"method": "test/important", "params": {"keep": True}})
            for number in range(33 if count == "mixed" else int(count)):
                log(number)
            send({"id": "server", "method": "window/logMessage",
                  "params": {"type": 3, "message": "request"}})
            reply = receive()
            assert reply["jsonrpc"] == "2.0" and reply["id"] == "server"
            assert reply["error"]["code"] == -32601 and "result" not in reply
            send({"id": message["id"], "result": count})
            send({"id": parked["id"], "result": parked["params"]})
            parked = None
        case "test/fresh":
            log("fresh")
            send({"id": message["id"], "result": "sent"})
        case "textDocument/hover":
            assert initializations == 1
            assert len(document_events) == hovers + 1
            opened = document_events[0]["params"]["textDocument"]
            assert message["params"]["textDocument"] == {"uri": opened["uri"]}
            position = message["params"]["position"]
            if hovers == 0:
                assert position == {"line": 0, "character": 6}
                assert opened["text"] == "/*😀*/old;"
                for number in range(1000):
                    log(number)
                answer = "old: number"
            else:
                assert hovers == 1 and position == {"line": 0, "character": 8}
                assert document_events[1]["method"] == "textDocument/didChange"
                answer = "next: string"
            hovers += 1
            send({"id": message["id"], "result": {"contents": answer}})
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
            if hovers:
                assert initializations == 1 and hovers == 2 and len(document_events) == 2
            assert "params" not in message
            send({"id": message["id"], "result": None})
        case "exit":
            sys.exit(0)
        case _:
            raise AssertionError(message)

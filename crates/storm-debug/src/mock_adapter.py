import json
import sys


def read():
    length = int(sys.stdin.buffer.readline().split(b":", 1)[1])
    assert sys.stdin.buffer.readline() == b"\r\n"
    return json.loads(sys.stdin.buffer.read(length))


def write(message):
    body = json.dumps(message).encode()
    sys.stdout.buffer.write(f"Content-Length: {len(body)}\r\n\r\n".encode() + body)
    sys.stdout.buffer.flush()


def respond(request, session=None):
    message = {
        "seq": 10,
        "type": "response",
        "request_seq": request["seq"],
        "command": request["command"],
        "success": True,
    }
    if session is not None:
        message["sessionId"] = session
    write(message)


first = read()
second = read()
assert "sessionId" not in first
assert second["sessionId"] == "worker"
assert first["arguments"]["adapterID"] == "pwa-node"

write({"seq": 1, "type": "event", "event": "initialized"})
write({
    "seq": 2,
    "type": "request",
    "command": "runInTerminal",
    "sessionId": "worker",
    "arguments": {"title": "fixture"},
})
respond(first, "worker")
respond(second, "worker")
respond(first)
reply = read()
assert reply["type"] == "response"
assert reply["sessionId"] == "worker"
assert reply["request_seq"] == 2
assert reply["command"] == "runInTerminal"
assert not reply["success"]
write({"seq": 3, "type": "event", "event": "terminated", "sessionId": "worker"})

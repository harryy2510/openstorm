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


def barrier(seq):
    # The next frame must be our reply. Any premature attach or configuration
    # request queued before this reply fails deterministically, without sleeps.
    write({"seq": seq, "type": "request", "command": "runInTerminal", "sessionId": "worker"})
    reply = read()
    assert reply["type"] == "response" and reply["request_seq"] == seq
    assert reply["sessionId"] == "worker" and not reply["success"]


def child(order):
    config = {"sessionId": "worker", "__pendingTargetId": "target"}
    write({"seq": 1, "type": "request", "command": "attachedChildSession",
           "arguments": {"config": config}})
    init = read()
    assert init["command"] == "initialize" and init["sessionId"] == "worker"
    signals = [
        {"type": "event", "event": "initialized"},
        {"type": "response", "command": "initialize", "request_seq": init["seq"],
         "success": True, "body": {"supportsConfigurationDoneRequest": True}},
    ]
    if order == "response-first":
        signals.reverse()
    write(dict(signals[0], seq=2, sessionId="worker"))
    barrier(3)
    write(dict(signals[1], seq=4, sessionId="worker"))
    attach = read()
    assert attach["command"] == "attach" and attach["sessionId"] == "worker"
    assert attach["arguments"] == config
    bp = read()
    assert bp["command"] == "setBreakpoints" and bp["sessionId"] == "worker"
    assert bp["arguments"] == {"source": {"path": "fixture.js"}, "breakpoints": [{"line": 1}]}
    barrier(5)
    respond(bp, "worker")
    done = read()
    assert done["command"] == "configurationDone" and done["sessionId"] == "worker"
    respond(done, "worker")
    respond(attach, "worker")
    write({"seq": 13, "type": "event", "event": "stopped", "sessionId": "worker",
           "body": {"threadId": 1}})


if len(sys.argv) > 1:
    child(sys.argv[1])
    sys.exit(0)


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

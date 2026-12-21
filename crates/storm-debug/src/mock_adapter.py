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


def inspection(held, mode):
    seq = 0

    def send(kind, **fields):
        nonlocal seq
        seq += 1
        write(dict(type=kind, seq=seq, sessionId="worker", **fields))

    def request(command):
        req = read()
        assert req["command"] == command and req["sessionId"] == "worker"
        return req

    def reply(req, success=True, **body):
        send("response", command=req["command"], request_seq=req["seq"],
             success=success, body=body)

    def stop(delay):
        send("event", event="stopped", body={"threadId": 1, "reason": "breakpoint"})
        stack = request("stackTrace")
        assert stack["arguments"]["threadId"] == 1
        if delay == "stackTrace":
            return stack
        reply(stack, stackFrames=[{"id": 2, "name": "main", "line": 1, "column": 1}])
        scopes = request("scopes")
        assert scopes["arguments"]["frameId"] == 2
        if delay != "scopes":
            reply(scopes, scopes=[{"variablesReference": 3}])
        if held == "evaluate" or mode.startswith(("resume-", "exit-")):
            watch = request("evaluate")
            assert watch["arguments"]["frameId"] == 2
            assert watch["arguments"]["expression"] == "x"
            if delay != "evaluate":
                reply(watch, result="42")
        if delay == "scopes":
            return scopes
        variables = request("variables")
        assert variables["arguments"]["variablesReference"] == 3
        if delay == "variables":
            return variables
        reply(variables, variables=[{"name": "x", "value": "42"}])
        if delay == "evaluate":
            return watch

    if mode.startswith("resume-"):
        scenario = mode.removeprefix("resume-")
        if scenario == "entry":
            send("event", event="stopped", body={"threadId": 1, "reason": "entry"})
            internal = request("continue")
        stop(None)
        send("event", event="output", body={"output": "ready"})
        if scenario == "entry":
            reply(internal)
            return
        if scenario == "exit":
            send("event", event="thread", body={"reason": "started", "threadId": 1})
            send("event", event="thread", body={"reason": "exited", "threadId": 2})
            write(dict(type="event", seq=100, sessionId="other", event="thread",
                       body={"reason": "exited", "threadId": 1}))
            for _ in range(2):
                send("event", event="thread", body={"reason": "exited", "threadId": 1})
            send("event", event="terminated", body={})
            return
        if scenario.startswith("thread"):
            write(dict(type="event", seq=100, sessionId="other", event="continued",
                       body={"threadId": 1, "allThreadsContinued": True}))
            send("event", event="continued", body={"threadId": 2, "allThreadsContinued": False})
            body = {"threadId": 2}
            if scenario == "thread-match":
                body = {"threadId": 1, "allThreadsContinued": False}
            elif scenario == "thread-all":
                body["allThreadsContinued"] = True
            send("event", event="continued", body=body)
            return
        step = request(held)
        assert step["arguments"]["threadId"] == 1
        if scenario.startswith("event"):
            send("event", event="continued", body={"threadId": 1})
        if "again" in scenario:
            stop(None)
            send("event", event="output", body={"output": "again"})
        if scenario.startswith("terminated"):
            send("event", event="terminated", body={})
        if scenario.endswith("reject"):
            reply(step, False, error={"format": "error" + "!" * 1024 + "\nextra"})
            if scenario == "reject":
                reply(request(held))
        elif scenario in ("true", "false"):
            reply(step, allThreadsContinued=scenario == "true")
        else:
            reply(step)
        return

    if mode in ("late-success", "late-error", "exit-success", "exit-error"):
        old = stop(held)
        send("event", event="output", body={"output": "ready"})
        success = mode.endswith("-success")
        if mode.startswith("exit-"):
            step = request("next")
            assert step["arguments"]["threadId"] == 1
            send("event", event="thread", body={"reason": "exited", "threadId": 1})
            stop(None)
            send("event", event="output", body={"output": "again"})
        else:
            reply(request("continue"))
        reply(old, success, error={"format": "obsolete"}, result="obsolete",
              stackFrames=[{"id": 2, "name": "old", "line": 1, "column": 1}],
              scopes=[{"variablesReference": 3}], variables=[{"name": "x", "value": "old"}])
        if mode.startswith("exit-"):
            reply(step, success, error={"format": "obsolete step"})
            child_stop = request("disconnect")
            assert child_stop["arguments"]["terminateDebuggee"]
            reply(child_stop)
            root_stop = read()
            assert root_stop["command"] == "disconnect" and "sessionId" not in root_stop
            assert root_stop["arguments"]["terminateDebuggee"]
            respond(root_stop)
        return

    if mode == "startup":
        reply(request(held), False, error={"format": "startup failed"})
        return

    old = stop(held)
    if mode == "replace":
        send("event", event="output", body={"output": "held"})
        new = request("evaluate")
        assert new["arguments"] == old["arguments"]
        reply(new, result="42")
    elif mode == "again":
        send("event", event="continued", body={"threadId": 1})
        stop(None)
    elif mode != "current":
        send("event", event=mode, body={"threadId": 1})
    send("event", event="output", body={"output": "real output"})
    reply(old, False, error={"format": "error" + "!" * 1024})


if len(sys.argv) == 3:
    inspection(*sys.argv[1:])
    sys.stdin.buffer.read()
    sys.exit(0)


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

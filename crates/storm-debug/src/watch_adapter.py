"""Controlled DAP watch replies for mounted and worker tests."""

import json
from pathlib import Path
import sys
import time


seq = 0


def send(kind, **fields):
    global seq
    seq += 1
    body = json.dumps(dict(type=kind, seq=seq, **fields)).encode()
    sys.stdout.buffer.write(f"Content-Length: {len(body)}\r\n\r\n".encode() + body)
    sys.stdout.buffer.flush()


def frame():
    length = int(sys.stdin.buffer.readline().split(b":", 1)[1])
    assert sys.stdin.buffer.readline() == b"\r\n"
    return json.loads(sys.stdin.buffer.read(length))


def read(command, session="worker"):
    request = frame()
    assert request["type"] == "request" and request["command"] == command
    assert request.get("sessionId") == session
    return request


def respond(request, success=True, **body):
    send("response", request_seq=request["seq"], command=request["command"],
         sessionId=request.get("sessionId"), success=success, body=body)


def result(request, text, success):
    if success:
        respond(request, result=text)
    else:
        respond(request, False, error={"format": text})


def output(line):
    send("event", event="output", body={"output": line})


def pause():
    send("event", event="stopped", sessionId="worker", body={"threadId": 1})
    stack = read("stackTrace")
    assert stack["arguments"]["threadId"] == 1
    respond(stack, stackFrames=[{"id": 2, "name": "main", "line": 1, "column": 1}])
    scopes = read("scopes")
    assert scopes["arguments"]["frameId"] == 2
    respond(scopes, scopes=[])


def batch(names):
    requests = []
    for name in names:
        request = read("evaluate")
        assert request["arguments"] == {"expression": name, "frameId": 2, "context": "watch"}
        requests.append(request)
    assert len({r["seq"] for r in requests}) == len(names)
    return requests


def gate(name):
    output(name)
    while not Path(name).exists():
        time.sleep(0.005)


def siblings():
    for target in ["A", "B"]:
        send("request", command="attachedChildSession",
             arguments={"config": {"sessionId": target}})
        respond(read("initialize", target))
        send("event", event="initialized", sessionId=target)
        respond(read("attach", target))
        respond(read("configurationDone", target))

    for name in ["A1", "B1", "A2"]:
        target = name[0]
        if name != "A2":
            send("event", event="stopped", sessionId=target, body={"threadId": 1})
        respond(read("stackTrace", target),
                stackFrames=[{"id": 2, "name": name, "line": 1, "column": 1}])
        respond(read("scopes", target), scopes=[{"variablesReference": 3}])
        respond(read("variables", target), variables=[{"name": "local", "value": name}])
        if name == "B1":
            output("show B")
            respond(read("continue", "B"), allThreadsContinued=False)

    gate("reply-0")
    # Each incoming request gives the worker another turn to drain stale commands.
    for _ in range(3):
        send("request", command="runInTerminal", sessionId="A")
        reply = frame()
        assert reply["type"] == "response" and reply["request_seq"] == seq
    output("show A")
    respond(read("continue", "A"), allThreadsContinued=False)
    output("resumed A")
    remaining = {"A", "B"}
    while remaining:
        request = frame()
        assert request["command"] == "disconnect"
        remaining.remove(request["sessionId"])
        respond(request)
    respond(read("disconnect", None))
    sys.stdin.buffer.read()


def adapter_source():
    for reference, value in [(1, "live"), (2147483647, "edited")]:
        send("event", event="stopped", sessionId="worker", body={"threadId": 1})
        stack = read("stackTrace")
        respond(stack, stackFrames=[
            dict(id=9, name="live", line=2, column=3,
                 source=dict(path=str(Path("disk.js").resolve()), sourceReference=reference)),
            dict(id=4, name="caller", line=1, column=3,
                 source=dict(path=str(Path("debug.cjs").resolve()))),
        ])
        scopes = read("scopes")
        assert scopes["arguments"]["frameId"] == 9
        respond(scopes, scopes=[dict(name="Local", variablesReference=3)])
        # The panel may submit its watch after the scopes reply.
        requests = {}
        for _ in range(2):
            request = frame()
            assert request["type"] == "request" and request["sessionId"] == "worker"
            requests[request["command"]] = request
        watch = requests["evaluate"]
        assert watch["arguments"] == {"expression": "x", "frameId": 9, "context": "watch"}
        respond(watch, result=value)
        variables = requests["variables"]
        assert variables["arguments"]["variablesReference"] == 3
        respond(variables, variables=[dict(name="x", value=value)])
        if reference == 1:
            gate("reply-0")


def mounted():
    if Path("siblings").exists():
        respond(read("initialize", None))
        send("event", event="initialized")
        respond(read("launch", None))
        respond(read("configurationDone", None))
        return siblings()
    for session, launch in [(None, "launch"), ("worker", "attach")]:
        respond(read("initialize", session))
        send("event", event="initialized", sessionId=session)
        respond(read(launch, session))
        respond(read("configurationDone", session))
        if session is None:
            send("request", command="attachedChildSession",
                 arguments={"config": {"sessionId": "worker"}})
    if Path("disk.js").exists():
        adapter_source()
    else:
        pause()
        watch_replies()
    output("complete")
    for session in ["worker", None]:
        respond(read("disconnect", session))
    sys.stdin.buffer.read()


def watch_replies():
    if Path("progress").exists():
        names = ["w" + str(i) for i in range(15)] + ["é" * 512]
        requests = batch(names)
        for i in reversed(range(16)):
            gate(f"reply-{i}")
            value = str(i) * 511 + "a😀" if i >= 14 else f"value-{i}"
            result(requests[i], value, i % 2 == 0)
    else:
        for i, value in enumerate(["old", "rejected", "fresh"]):
            request, = batch(["x"])
            gate(f"reply-{i}")
            result(request, value, i != 1)


def coalescing():
    pause()
    old = batch("abcd")
    output("held")
    send("request", sessionId="worker", command="runInTerminal")
    barrier = frame()
    assert barrier["type"] == "response" and barrier["request_seq"] == seq
    assert barrier["sessionId"] == "worker" and not barrier["success"]
    for i, request in enumerate(old[:2]):
        result(request, "obsolete", i == 0)
    current = batch("abcd")
    for i, request in enumerate(old[2:]):
        result(request, "obsolete", i == 0)
    pause()
    next_pause = batch("abcd")
    for i, request in enumerate(current):
        result(request, "obsolete", i % 2 == 0)
    for request in next_pause:
        result(request, "live", True)
    pause()
    final, = batch(["final"])
    for field in [dict(sessionId="other"), dict(command="scopes"), dict(request_seq=0)]:
        fields = dict(sessionId="worker", command="evaluate", request_seq=final["seq"])
        fields.update(field)
        send("response", success=True, body={"result": "wrong"}, **fields)
    result(final, "last", True)
    output("done")
    sys.stdin.buffer.read()


if len(sys.argv) > 1:
    coalescing()
else:
    mounted()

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


def breakpoint_peer(mode, project):
    state = {None: {}, "worker": {}}
    if mode == "identity":
        state["other"] = {}
    a, b = project + "/a.js", project + "/b.js"

    def request(command, target=None):
        req = read()
        assert req["command"] == command and req.get("sessionId") == target
        return req

    def replace(req, path, lines, success=True, verified=True, results=None):
        target = req.get("sessionId")
        assert req["command"] == "setBreakpoints"
        assert req["arguments"] == {
            "source": {"path": path},
            "breakpoints": [{"line": line} for line in lines],
        }
        reply = dict(seq=20, type="response", command=req["command"],
                     request_seq=req["seq"], success=success)
        if target is not None:
            reply["sessionId"] = target
        if success:
            if lines:
                state[target][path] = lines
            else:
                del state[target][path]
            if results is None:
                results = [{"verified": verified} for _ in lines]
            reply["body"] = {"breakpoints": results}
        else:
            reply["message"] = "A rejected"
        write(reply)

    def root(path, lines, **options):
        replace(request("setBreakpoints"), path, lines, **options)

    def change(target, **point):
        event = dict(seq=60, type="event", event="breakpoint",
                     body={"reason": "changed", "breakpoint": point})
        if target is not None:
            event["sessionId"] = target
        write(event)

    pending = {"id": 41, "verified": False, "message": "waiting for source map"}
    if mode == "verification":
        root(a, [12, 37], results=[{"id": 99, "verified": True}, pending])
        respond(request("configurationDone"))
        change(None, id=41, line=80)
        change(None, verified=True, line=81)
        change(None, id=42, verified=True, line=82)
        root(b, [7])
        for _ in range(2):
            change(None, id=41, verified=True, line=83)
        change(None, id=99, verified=False, reason="pending")
        step = request("next")
        assert step["arguments"] == {"threadId": 1}
        respond(step)
    elif mode == "identity":
        def pair():
            requests = [read(), read()]
            return {req["sessionId"]: req for req in requests}

        first = pair()
        for child in ("worker", "other"):
            replace(first[child], a, [37], results=[pending])
        change("worker", id=41, verified=True, line=83)
        second = pair()
        replace(second["other"], a, [48], success=False)
        replace(second["worker"], a, [48], results=[dict(pending, id=42)])
        change("other", id=41, verified=True, line=84)
        change("worker", id=41, verified=False, line=83)
        write(dict(seq=61, type="event", event="terminated", sessionId="other"))
        change("other", id=41, verified=False, line=84)
        replace(request("setBreakpoints", "worker"), a, [])
        change("worker", id=42, verified=True, line=85)
        respond(request("disconnect", "worker"), "worker")
    elif mode == "capacity":
        for start in range(1, 1281, 256):
            lines = list(range(start, start + 256))
            points = [dict(pending, id=line) for line in lines]
            points[-1]["message"] = "遅延🦀\r\n" * 2048
            root(a, lines, results=points)
            if start > 1:
                change(None, id=start - 1, verified=True, line=9000)
    elif mode == "progress":
        # Root and child requests may be queued in either order. The root
        # keeps rejecting A even while the child accepts the same selection.
        first = [read(), read()]
        requests = {req.get("sessionId"): req for req in first}
        barrier(21)
        replace(requests[None], a, [1], success=False)
        root(b, [7])
        root(a, [2], success=False)
        done = request("configurationDone")
        respond(done)
        step = request("next")
        assert step["arguments"] == {"threadId": 1}
        respond(step)
        replace(requests["worker"], a, [1])
        replace(request("setBreakpoints", "worker"), b, [7])
        replace(request("setBreakpoints", "worker"), a, [2])
        respond(request("configurationDone", "worker"), "worker")
        assert state[None] == {b: [7]} and state["worker"] == {a: [2], b: [7]}
        root(a, [2], success=False)
        barrier(22)
        respond(request("disconnect", "worker"), "worker")
    elif mode == "encoding":
        z = project + "/z.js"

        def both(path, lines, success=True):
            pair = [read(), read()]
            assert {req.get("sessionId") for req in pair} == {None, "worker"}
            for req in pair:
                replace(req, path, lines, success=success)

        both(z, [1])
        both(z, [], success=False)
        assert all(files == {z: [1]} for files in state.values())
        barrier(25)
        both(z, [])
        assert all(not files for files in state.values())
        both(b, [7])
        assert all(files == {b: [7]} for files in state.values())
        respond(request("disconnect", "worker"), "worker")
    elif mode == "held":
        root(a, [1])
        for sent, latest in [(2, 4), (5, 4)]:
            held = request("setBreakpoints")
            barrier(30 + sent)
            replace(held, a, [sent])
            root(a, [latest])
        assert state[None] == {a: [4]}
    else:
        lines = [1, 3]
        if mode == "clear":
            root(a, lines)
            root(a, [], success=False)
            assert state[None] == {a: lines}
        elif mode == "add":
            root(a, lines, success=False)
            assert state[None] == {}
        else:
            root(a, lines, verified=False)
        barrier(40)
        if mode != "unverified":
            root(a, [] if mode == "clear" else lines)
        root(b, [7])
        expected = {b: [7]} if mode == "clear" else {a: lines, b: [7]}
        assert state[None] == expected
    stop = request("disconnect")
    assert stop["arguments"]["terminateDebuggee"]
    respond(stop)


def variable_peer(mode):
    def request(command, target):
        req = read()
        assert req["command"] == command and req.get("sessionId") == target
        return req

    def reply(req, success=True, **body):
        write(dict(type="response", seq=20, sessionId=req["sessionId"],
                   command=req["command"], request_seq=req["seq"],
                   success=success, body=body))

    def event(name, **body):
        write(dict(type="event", seq=21, sessionId="worker", event=name, body=body))

    def inspect(target, value):
        write(dict(type="event", seq=22, sessionId=target, event="stopped",
                   body={"threadId": 1, "reason": "breakpoint"}))
        stack = request("stackTrace", target)
        assert stack["arguments"]["threadId"] == 1
        frames = [dict(id=2, name="main", line=1, column=1)]
        if mode == "sources":
            disk = "/project/display.js"
            frames[0]["source"] = dict(path=disk, sourceReference=1)
            for identity, source in [
                (8, dict(path=disk, sourceReference=2147483647)),
                (7, dict(path=disk, sourceReference=0)),
                (5, dict(path=disk)),
                (1, None),
                (4, dict(path="relative.js")),
            ]:
                row = dict(id=identity, name="caller", line=1, column=1)
                if source is not None:
                    row["source"] = source
                frames.append(row)
        reply(stack, stackFrames=frames)
        scopes = request("scopes", target)
        assert scopes["arguments"]["frameId"] == 2
        watch = request("evaluate", target)
        assert watch["arguments"]["expression"] == "x"
        assert watch["arguments"]["frameId"] == 2
        reply(watch, result=value)
        chain = [dict(name="Local", variablesReference=9),
                 dict(name="Closure", variablesReference=3),
                 dict(name="Block", variablesReference=7)]
        refs = [9, 3, 7]
        if mode == "limits":
            chain.insert(0, dict(variablesReference=1, expensive=True))
            chain.insert(2, dict(variablesReference=0))
            chain.extend([dict(variablesReference=4), dict(variablesReference=5)])
            refs.append(4)
        reply(scopes, scopes=chain)
        pending = []
        for ref in refs:
            req = request("variables", target)
            assert req["arguments"] == {"variablesReference": ref, "count": 100}
            pending.append(req)
        barrier(23)
        return pending

    pending = inspect("worker", "old")
    if mode == "sources":
        mode = "012"
    if mode.isdigit():
        for index in map(int, mode):
            name = ["Local", "Closure", "Block"][index]
            rows = [dict(name="x" if i == 0 else str(i), value=f"{name}:{i}")
                    for i in range([2, 3, 1000][index])]
            reply(pending[index], variables=rows)
        return
    if mode == "limits":
        response = dict(type="response", seq=24, sessionId="worker", success=True,
                        command="variables", request_seq=pending[0]["seq"])
        write(dict(response, sessionId="sibling"))
        write(dict(response, command="scopes"))
        write(dict(response, request_seq=999))
        for i in (3, 0):
            text = str(i) + "🦀" * 1000
            reply(pending[i], variables=[dict(name=text, value=text)])
        reply(pending[1], False, error={"format": "closure rejected"})
        reply(pending[2], variables=[])
        return

    reply(pending[2], variables=[dict(name="x", value="old")])
    if mode == "resume":
        resume = request("continue", "worker")
        assert resume["arguments"]["threadId"] == 1
        reply(resume)
    elif mode == "exit":
        event("thread", reason="exited", threadId=1)
    elif mode == "terminated":
        event("terminated")
    elif mode in ("again", "sibling"):
        fresh = inspect("worker" if mode == "again" else "sibling", "fresh")
        reply(fresh[2], variables=[dict(name="x", value="block")])
    elif mode == "stop":
        child_stop = request("disconnect", "worker")
        root_stop = request("disconnect", None)
        assert child_stop["arguments"]["terminateDebuggee"]
        assert root_stop["arguments"]["terminateDebuggee"]
        respond(child_stop, "worker")
        respond(root_stop)
        return
    reply(pending[0], variables=[dict(name="x", value="obsolete")])
    reply(pending[1], False, error={"format": "obsolete error"})
    if mode in ("again", "sibling"):
        reply(fresh[0], variables=[dict(name="x", value="local")])
        reply(fresh[1], variables=[dict(name="x", value="closure")])


def siblings(children, live, script):
    def expect(target, name):
        req = read()
        assert req.get("sessionId") == target and req["command"] == name, req
        return req

    def reply(req, success=True, **body):
        write(dict(type="response", seq=req["seq"], sessionId=req["sessionId"],
                   command=req["command"], request_seq=req["seq"], success=success,
                   body=body, message="denied" if not success else ""))

    for target in children:
        config = {"sessionId": target}
        write(dict(type="request", seq=1, command="attachedChildSession",
                   arguments={"config": config}))
        reply(expect(target, "initialize"))
        write(dict(type="event", seq=2, event="initialized", sessionId=target))
        attach = expect(target, "attach")
        assert attach["arguments"] == config
        reply(expect(target, "configurationDone"))
        reply(attach)

    held = []
    watch = "x"
    for token in script.split():
        target = token[0]
        if token in ("ok", "deny"):
            for req, body in held:
                reply(req, token == "ok", **body)
            held.clear()
        elif token[1:] in ("+", ">", "?"):
            req = expect(target, "next" if token.endswith(">") else "continue")
            assert req["arguments"]["threadId"] == 1
            if token.endswith("?"):
                held.append((req, {"allThreadsContinued": False}))
            else:
                reply(req, allThreadsContinued=False)
        elif token.endswith("="):
            watch = "y"
            req = expect(target, "evaluate")
            assert req["arguments"]["expression"] == watch
            reply(req, result="changed")
        else:
            stack = expect(target, "stackTrace")
            assert stack["arguments"]["threadId"] == 1
            reply(stack, stackFrames=[dict(id=2, name=token, line=1, column=1)])
            scopes = expect(target, "scopes")
            assert scopes["arguments"]["frameId"] == 2
            reply(scopes, scopes=[dict(variablesReference=3)])
            evaluation = expect(target, "evaluate")
            assert evaluation["arguments"]["frameId"] == 2
            assert evaluation["arguments"]["expression"] == watch
            variables = expect(target, "variables")
            assert variables["arguments"]["variablesReference"] == 3
            results = [(evaluation, dict(result=token)),
                       (variables, dict(variables=[dict(name="local", value=token)]))]
            if token.endswith("*"):
                held.extend(results)
            else:
                for req, body in results:
                    reply(req, **body)

    assert not held
    remaining = set(live)
    while remaining:
        req = read()
        assert req["command"] == "disconnect" and req["arguments"]["terminateDebuggee"]
        remaining.remove(req["sessionId"])
        reply(req)
    root = expect(None, "disconnect")
    assert root["arguments"]["terminateDebuggee"]
    respond(root)
    sys.stdin.buffer.read()


if len(sys.argv) == 5 and sys.argv[1] == "siblings":
    siblings(*sys.argv[2:])
    sys.exit(0)


if len(sys.argv) == 3 and sys.argv[1] == "variables-peer":
    variable_peer(sys.argv[2])
    sys.stdin.buffer.read()
    sys.exit(0)


if len(sys.argv) == 4 and sys.argv[1] == "breakpoints":
    breakpoint_peer(*sys.argv[2:])
    sys.exit(0)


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

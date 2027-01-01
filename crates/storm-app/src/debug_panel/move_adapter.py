"""Acknowledge, hold or reject source replacements in a mounted project."""

import json
from pathlib import Path
import sys
import time


seq = 0


def send(**fields):
    global seq
    seq += 1
    data = json.dumps(dict(seq=seq, **fields)).encode()
    sys.stdout.buffer.write(f"Content-Length: {len(data)}\r\n\r\n".encode() + data)
    sys.stdout.buffer.flush()


def output(text):
    send(type="event", event="output", body={"output": text})


def hold(command):
    flag = Path(command)
    if flag.exists():
        output("held " + command)
        deadline = time.monotonic() + 15
        while flag.exists():
            assert time.monotonic() < deadline
            time.sleep(0.01)
        # The worker drains pending settings between incoming messages.
        output("released " + command)


while True:
    length = int(sys.stdin.buffer.readline().split(b":", 1)[1])
    assert sys.stdin.buffer.readline() == b"\r\n"
    request = json.loads(sys.stdin.buffer.read(length))
    command = request["command"]
    success = True
    if command == "setBreakpoints":
        args = request["arguments"]
        source = Path(args["source"]["path"])
        assert source.parent == Path.cwd()
        lines = [bp["line"] for bp in args["breakpoints"]]
        record = f"{source.name} {lines}"
        hold(command)
        if Path("reject").exists() and not lines:
            Path("reject").unlink()
            success = False
    if command == "initialize":
        hold(command)
    send(type="response", command=command, request_seq=request["seq"],
         success=success, message="rejected" if not success else "", body={})
    if command == "initialize":
        send(type="event", event="initialized")
    elif command == "setBreakpoints":
        output("set " + record)
    elif command == "configurationDone":
        output("configured")
    elif command == "disconnect":
        break

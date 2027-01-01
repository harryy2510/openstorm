#!/usr/bin/env python3
"""Leave a silent descendant holding pipe ends until the test releases it."""

import json
import os
from pathlib import Path
import signal
import sys
import time


def receive(method):
    n = int(sys.stdin.buffer.readline().split(b":")[1])
    assert sys.stdin.buffer.readline() == b"\r\n"
    msg = json.loads(sys.stdin.buffer.read(n))
    assert msg["method"] == method
    return msg["id"] if "id" in msg else None


def respond(request_id, result):
    body = json.dumps(dict(jsonrpc="2.0", id=request_id, result=result)).encode()
    sys.stdout.buffer.write(f"Content-Length: {len(body)}\r\n\r\n".encode() + body)
    sys.stdout.buffer.flush()


signal.alarm(30)
assert os.get_blocking(0) and os.get_blocking(1)
mode = Path("mode").read_text()
if mode in ("silent", "init-error"):
    request = receive("initialize")
    Path("pid").write_text(str(os.getpid()))
    Path("pid").rename("received")
    if mode == "init-error":
        body = json.dumps({"jsonrpc": "2.0", "id": request,
                           "error": {"code": -32603, "message": "failed"}}).encode()
        sys.stdout.buffer.write(f"Content-Length: {len(body)}\r\n\r\n".encode() + body)
        sys.stdout.buffer.flush()
    signal.pause()
    sys.exit(1)

hold_both = mode in ("full", "held-init")
if not os.fork():
    signal.alarm(30)
    if not hold_both:
        os.close(0)
    Path("held").touch()
    while Path("mode").exists() and not Path("release").exists():
        if Path("probe").exists():
            os.fstat(1)
            if hold_both:
                os.fstat(0)
            Path("alive").touch()
        time.sleep(0.01)
    os.close(1)
    if hold_both:
        os.close(0)
    Path("released").touch()
    os._exit(0)

if mode == "graceful":
    respond(receive("initialize"), {"capabilities": {}})
    receive("initialized")
    respond(receive("shutdown"), None)
    receive("exit")
    Path("exit").touch()
else:
    if mode == "held-init":
        receive("initialize")
        Path("pid").write_text(str(os.getpid()))
        Path("pid").rename("received")
    if mode == "partial":
        receive("test/defer")
        os.write(1, b"Content-Length: 100\r\n\r\n{")
        Path("partial").touch()
    signal.pause()

"""Controlled child body. Tests prepend the build identity and fault, never via driver settings."""
from hashlib import sha256
import json
import os
from pathlib import Path
import sys
import time


def digest(path):
    return sha256(Path(path).read_bytes()).hexdigest()


env = dict(os.environ)
env.pop("LC_CTYPE", None)  # CPython may coerce the C locale.
tag = env["SYNTAX_SLOT"]
block, mode, pair, pos = tag.split("-")
run = env["LIVE_RUN"]
output = Path(env["OPENSTORM_SCROLL_OUTPUT"])
fixture = Path(sys.argv[1])
exe = Path(sys.argv[0])
side = env["REUSE_PATH"] if BUILD == "B" else BUILD
replay = env.get("REPLAY_FILE")
assert env["OPENSTORM_PERF"] == "scroll"
assert env["REUSE_PATH"] == side == pair[int(pos)]
assert env["OPENSTORM_SCROLL_WORK"] == mode
assert env["FIXTURE_BYTES"] == str(fixture.stat().st_size)
assert (run != "live") == bool(replay)
assert not replay or Path(replay) == output.parent / (tag + ".tape")
if FAULT == "timeout":
    time.sleep(120)
if FAULT == "overflow":
    print("x" * 65537)
    sys.exit(0)
if FAULT == "alias" and output.name == "1.journal":
    (output.parent / "2.log").symlink_to(output.parent / "0.journal")
if FAULT in ("replace log", "write log"):
    log = output.with_suffix(".log")
    if FAULT == "replace log":
        log.unlink()
    log.write_bytes(b"fake")
if FAULT == "swap " + pair and replay:
    replay = str(output.parent / (tag[:-1] + str(1 - int(pos)) + ".tape"))
if FAULT == "drift" and replay:
    Path(replay).chmod(0o600)
    Path(replay).write_bytes(b"changed")
if FAULT == "fixture drift":
    fixture.write_bytes(b"changed")
if FAULT == "duplicate output" and output.name == "0.journal":
    output.with_name("1.journal").write_bytes(b"earlier")
ticket = env["OPENSTORM_SCROLL_TICKET"]
envelope = dict(tag=tag, run=run, pid=os.getpid(), ticket=ticket, journal="opaque")
for field, wrong in dict(tag=tag[:-1] + "1", run="second", pid=os.getpid() + 1,
                         ticket=ticket.rsplit("-", 1)[0] + "-3").items():
    if FAULT == f"envelope {run} {field}":
        envelope[field] = wrong
with output.open("xb") as stream:
    stream.write(json.dumps(envelope).encode())
if FAULT == "copied" and output.name == "1.journal":
    output.write_bytes(output.with_name("0.journal").read_bytes())
binding = dict(launch=tag, source=SOURCE, side=side, mode=env["OPENSTORM_SCROLL_WORK"],
               binary=digest(exe), fixture=digest(fixture), size=fixture.stat().st_size,
               canvas=[0, 0, 800, 550, 2])
row = dict(pid=os.getpid(), key=[int(block), mode, pair, int(pos), run], binding=binding,
           selected=side, argv=sys.argv, settings=env, journal=digest(output),
           tape=digest(replay) if replay else None)
if FAULT in binding:
    binding[FAULT] = {"canvas": [1, 0, 800, 550, 2], "source": "a"*40, "size": 1,
                      "launch": "other", "mode": "off", "side": "U"}.get(FAULT, "f"*64)
elif FAULT in env:
    env[FAULT] = "wrong"
elif FAULT == "ticket":
    env["OPENSTORM_SCROLL_TICKET"] = tag
elif FAULT == "argv":
    row["argv"].reverse()
elif FAULT == "pid":
    row["pid"] += 1
elif FAULT == "selected":
    row["selected"] = "U"
elif FAULT == "key":
    row["key"][3] = 1
elif FAULT == "journal":
    row["journal"] = "0"*64
elif FAULT == "missing":
    sys.exit(0)
print(json.dumps(row))

#!/usr/bin/env python3
"""Controlled child for mounted tests only."""
import json
import os
from pathlib import Path
import sys

root = Path(sys.argv[0]).parent
case = (root / "case").read_text()
env = os.environ
kind = "idle" if env.get("OPENSTORM_PERF_IDLE_FOCUS") == "1" else env["OPENSTORM_PERF"]
pid = os.getpid()
settings = {k: v for k, v in env.items() if k.startswith("OPENSTORM_")}
with (root / "actual").open("a") as out:
    print(json.dumps([kind, pid, sys.argv, settings]), file=out)


def event(name, **fields):
    print("openstorm-perf", json.dumps(dict(event=name, **fields)), flush=True)


if case == "ok" and kind in ("startup", "open"):
    print(pid, file=sys.stderr, flush=True)

if kind == "startup":
    if case == "directory-alias" and not (root / "redirect").exists():
        directory = root / "work/measured/pr"
        directory.rename(root / "redirect")
        directory.symlink_to(root / "redirect", target_is_directory=True)
    if case == "occupied" and not (root / "work/pr.json").exists():
        with (root / "work/pr.json").open("x") as out:
            out.write("prior report")
    if case == "stale" and not (root / "work/traces/24.json").exists():
        with (root / "work/traces/24.json").open("x") as out:
            out.write("prior journal")
    if case == "noisy":
        sys.stderr.write("x" * 70000)
        sys.exit(1)
    event("first_frame")
elif kind == "open":
    event("first_highlight")
elif kind == "type":
    event("first_highlight")
    event("keystrokes", samples_us=[20] * 1000, missed=0)
    event("end")
elif kind == "scroll":
    event("first_highlight")
    path = Path(env["OPENSTORM_SCROLL_OUTPUT"])
    ticket = env["OPENSTORM_SCROLL_TICKET"]
    attempts = [None if n in (500, 1000) else n + pid for n in range(1, 1001)]
    with path.open("x") as out:
        json.dump(dict(ticket=ticket, pid=pid, path=str(path), journal=attempts), out)
        if case == "overflow":
            out.truncate((128 << 20) + 1)
    if case == "log-alias" and path.name == "26.json":
        first = path.with_name("24.json")
        (root / "saved").write_bytes(first.read_bytes())
        (root / "work/pr/scroll-2.log").hardlink_to(first)
    event("scroll", samples_us=[v for v in attempts if v is not None], missed=2)
    if case == "truncated":
        print('openstorm-perf {"event":"end"}', end="", flush=True)
    elif case != "lost":
        event("end")
elif kind in ("search", "find_in_files"):
    event("search_supported")
    event("search_results", samples_us=[800] * (100 if kind == "search" else 1))
elif kind == "analysis":
    event("analysis_supported")
    event("analysis_results", samples_us=[20, 30])
elif kind == "idle":
    event("first_frame", idle_focus=True)
    assert input() == "begin"
    event("idle_begin", active_at_start=True)
    assert input() == "finish"
    event("idle_finish", active_throughout=True)
else:
    sys.exit(1)

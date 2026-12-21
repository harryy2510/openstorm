"""Join six Scroll launches without interpreting T144 journal contents."""
from pathlib import Path
import re
import sys

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "editor-order"))
import prefix
from prefix import ROLES, decode, exact, read, require

IDENTITY = ("invocation", "sequence", "role", "position", "round", "executable", "pid")
LIMIT = 128 << 20


def records(path, count):
    data = read(path)
    lines = data.split(b"\n")
    require(len(lines) == count + 1 and not lines[-1]
            and all(0 < len(line) < 65536 for line in lines[:-1]), "truncated or extra record")
    return [decode(line) for line in lines[:-1]]


def bind(work, namespace, targets, prepared, seen):
    """Use reserve's original namespace and a shared set across invocations."""
    invocation = prepared["invocation"]
    require(re.fullmatch("[0-9a-f]{32}", namespace) and prepared["condition"] == "E"
            and prepared["mode"] == "on" and 1 <= invocation <= 9, "wrong Scroll invocation")
    reports = {}
    for role, name in zip(ROLES, ("pr.json", "main.json")):
        report = reports[role] = decode(read(work / name))
        idle = report["idle"]
        require(report["paired_launches"] is True and idle["role"] == role
                and idle["revision"] == targets[role]["revision"] and idle["sample_seconds"] == 30
                and type(idle["run_id"]) is int and idle["run_id"] == targets[role]["run_id"],
                "misbound report")
    events = records(work / "events.jsonl", 150)
    sessions = prefix.reconcile(work, targets, prepared, events, reports)
    scroll = [s for s in sessions if s["session"] == "scroll"]
    root = work / "traces"
    paths = [root / f'{s["sequence"]}.json' for s in scroll]
    require(root.resolve() == root and root.stat().st_mode & 0o077 == 0
            and set(root.iterdir()) == set(paths), "unexpected journals")
    rows = records(work / "scroll.jsonl", 6)
    result = []
    for row, session, path in zip(rows, scroll, paths, strict=True):
        seq = session["sequence"]
        launch = events[2 * seq - 1]
        identity = {k: launch[k] for k in IDENTITY}
        ticket = f"{namespace}-{invocation}-{seq}"
        require(ticket not in seen and path not in seen, "reused launch")
        data = read(path, LIMIT)
        frames = row["frames"]
        exact(row, dict(**identity, path=str(path), ticket=ticket, bytes=len(data),
                        frames=frames, end={"event": "end"}), "wrong Scroll launch or end")
        us = frames["samples_us"]
        exact(frames, dict(event="scroll", samples_us=us, missed=session["misses"]),
              "wrong raw frame count")
        require(type(us) is list and all(type(v) is int and 0 <= v < 2**64 for v in us),
                "invalid raw timing")
        pool = reports[session["role"]]["samples"]["scroll_ms"]
        start, stop = session["frame_start"], session["frame_end"]
        require([v / 1000.0 for v in us] == pool[start:stop], "wrong Scroll slice")
        envelope = decode(data)
        exact(envelope, dict(ticket=ticket, pid=session["pid"], path=str(path),
                             journal=envelope["journal"]), "switched journal")
        require(bool(envelope["journal"]), "empty journal")
        seen.update((ticket, path))
        result.append(dict(**row, frame_start=start, frame_end=stop, sample_index=session["sample_index"]))
    return result

"""Join one paired invocation to its own editor reports and T123 traces."""
from pathlib import Path
import sys

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "editor-order"))
import prefix
from prefix import decode, exact, read, require

IDENTITY = ("invocation", "sequence", "role", "executable", "pid", "round", "position")
KEY = {"ordinal", "start", "returned", "paint_before_return", "paint", "d14_ns"}


def u64(n):
    return type(n) is int and 0 <= n < 2**64


def delta(start, end):
    require(type(end) is list and len(end) == 3 and all(map(u64, end)), "invalid clock triple")
    elapsed = [b - a for a, b in zip(start, end)]
    require(min(elapsed) >= 0, "reversed clock")
    return elapsed


def phases(keys, samples_us, missed):
    """T123 callback order. A null ordinal consumes no D14 sample."""
    require(type(keys) is list and len(keys) == 1000, "expected 1000 keys")
    previous = [0, 0, 0]
    samples = []
    result = []
    for i, key in enumerate(keys):
        require(type(key) is dict and key.keys() == KEY
                and u64(key["ordinal"]) and key["ordinal"] == i, "invalid key")
        start, returned, paint = key["start"], key["returned"], key["paint"]
        early, ns = key["paint_before_return"], key["d14_ns"]
        require(type(early) is bool, "missing callback order")
        delta(previous, start)
        if paint is None:
            require(ns is None and not early, "invalid missed paint")
            delta(start, returned)
            previous = returned
            result.append(None)
            continue

        middle, last = (paint, returned) if early else (returned, paint)
        first = delta(start, middle)
        second = delta(middle, last)
        previous = last
        # The synchronous return completes dispatch outside the focused paint timer.
        require(u64(ns) and ns == paint[0] - start[0], "wrong D14 nanoseconds")
        samples.append(ns // 1000)
        result.append(dict(order="synchronous" if early else "deferred",
                           first=first, second=second, d14_ns=ns))
    require(samples == samples_us and 1000 - len(samples) == missed, "trace differs from frames")
    return result


def records(path, count):
    lines = read(path).splitlines()
    require(len(lines) == count, "missing or extra journal record")
    return [decode(line) for line in lines]


def bind(work, targets, prepared, reports):
    """Use independently expected T165 targets and preparation, with both parsed reports.

    T172 pins the revision schedule. The capture caller checks executable hashes,
    project sessions and reuse across invocations.
    """
    events = records(work / "events.jsonl", 150)
    sessions = prefix.reconcile(work, targets, prepared, events, reports)
    types = [s for s in sessions if s["session"] == "type"]
    invocation, mode = prepared["invocation"], prepared["mode"]
    require(len(types) == 6 and invocation <= 8, "expected paired editor invocation")
    for role, target in targets.items():
        idle = reports[role]["idle"]
        require(idle["role"] == role and idle["revision"] == target["revision"]
                and u64(idle["run_id"]) and idle["run_id"] == target["run_id"] > 0,
                "wrong report identity")

    raw = records(work / "typing.jsonl", 6)
    directory = work / "traces"
    paths = [directory / f'{s["sequence"]}.json' for s in types]
    expected = set(paths) if mode == "on" else set()
    require(directory.resolve() == directory and set(directory.iterdir()) == expected,
            "missing or unexpected traces")

    slots = []
    seen = set()
    for session, row, path in zip(types, raw, paths):
        launch = events[2 * session["sequence"] - 1]
        identity = {field: launch[field] for field in IDENTITY}
        frames = row["frames"]
        exact(row, dict(**identity, path=str(path), frames=frames), "misbound Type record")
        samples = frames["samples_us"]
        missed = session["misses"]
        exact(frames, dict(event="keystrokes", samples_us=samples, missed=missed),
              "invalid keystrokes event")
        require(type(samples) is list and all(map(u64, samples)), "invalid sample")
        role = session["role"]
        pool = reports[role]["samples"]["keystroke_ms"]
        measured = pool[session["frame_start"]:session["frame_end"]]
        require([float(us) / 1000 for us in samples] == measured, "wrong T95 slice")
        # As in T123, reject wholesale replay even with a rewritten PID and path.
        vector = tuple(samples)
        require(vector not in seen, "reused keystrokes")
        seen.add(vector)

        timing = None
        if mode == "on":
            trace = decode(read(path))
            keys = trace["keys"]
            exact(trace, dict(pid=session["pid"], path=str(path), keys=keys), "wrong trace")
            timing = phases(keys, samples, missed)
        slots.append(dict(invocation=invocation, mode=mode, revision=session["revision"],
                          role=role, round=session["round"], position=session["position"],
                          samples_us=samples, missed=missed, phases=timing))
    return slots

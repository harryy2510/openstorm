"""Reconcile one observed editor prefix, through the first picker launch."""
from collections import defaultdict
import math
from pathlib import Path
import sys

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "scroll-archive"))
from compare import COUNT, ROLES, counts, rank, read
from sources import decode, require

DIRS = dict(zip(ROLES, ("pr", "main")))
TIMED = {"startup": "cold_start_ms", "open": "open_to_highlight_ms"}
FRAMES = {"type": ("keystroke", "keystroke_missed"), "scroll": ("scroll", COUNT)}
SEARCH = {"search_everywhere_p50_ms", "search_everywhere_p99_ms", "find_in_files_first_ms"}


def exact(record, expected, message):
    # JSON booleans must never stand in for coordinates or success.
    require(type(record) is dict and record == expected
            and all(type(record[k]) is type(v) for k, v in expected.items()), message)


def number(value):
    return type(value) in (float, int) and 0 <= value and math.isfinite(value)


def order(work):
    for position, role in enumerate(ROLES, 1):
        yield "warmup", role, 0, position, None
    small, large = (str(work / name) for name in ("5000.ts", "10000.ts"))
    for r in range(3):
        for kind in ("startup", "open"):
            for pair in range(5):
                reverse = (r * 5 + pair) % 2 == (1 if kind == "startup" else 0)
                for pos, role in enumerate(ROLES[::-1] if reverse else ROLES, 1):
                    yield kind, role, r + 1, pos, small if kind == "open" else None
        for pos, role in enumerate(ROLES[::-1] if r == 1 else ROLES, 1):
            yield "type", role, r + 1, pos, small
            yield "scroll", role, r + 1, pos, large


def bind_frames(work, target, done, row, samples):
    kind, role, r = done["session"], done["role"], done["round"]
    prefix, count = FRAMES[kind]
    frames, missed = done["samples_ms"], done["missed"]
    require(type(frames) is list and type(missed) is int, "invalid frame evidence")
    stats = counts(frames, ())
    require(missed == stats["misses"], "expected 1000 attempts")
    pool = samples[prefix + "_ms"]
    log = f"{DIRS[role]}/{kind}-{r}.log"
    expected = dict(session=kind, round=r, position=done["position"], role=role,
                    revision=target["revision"], run_id=target["run_id"], log=log,
                    success=True, sample_index=r - 1, frame_start=len(pool),
                    frame_end=len(pool) + len(frames))
    exact(row, expected, "stale or misbound T95 entry")
    read(work / log, 65536)
    pool.extend(frames)
    samples[count].append(missed if kind == "type" else stats["drops"])
    for pct in (50, 99):
        samples[f"{prefix}_p{pct}_ms"].append(rank(frames, pct))
    return dict(sequence=done["sequence"], pid=done["pid"], **expected, **stats)


def check_report(report, expected):
    samples, metrics = report["samples"], report["metrics"]
    require(type(samples) is dict and type(metrics) is dict, "malformed report")
    if not expected:
        require(samples.keys() <= SEARCH and metrics.keys() <= SEARCH, "editor data in S")
        return
    for key, values in expected.items():
        actual = samples[key]
        require(type(actual) is list and actual == values and all(map(number, actual)),
                f"misbound {key}")
    pooled = {key: rank(expected[key], 50) for key in TIMED.values()}
    for prefix, count in FRAMES.values():
        pooled[count] = sum(expected[count]) / 3
        for pct in (50, 99):
            pooled[f"{prefix}_p{pct}_ms"] = rank(expected[prefix + "_ms"], pct)
    for key, value in pooled.items():
        require(number(metrics[key]) and metrics[key] == value, f"invalid aggregate {key}")


def evidence(work, editor):
    index = work / "editor-rounds.log"
    if not editor:
        require(not any(p.name in ("editor-rounds.log", "5000.ts", "10000.ts")
                        for p in work.iterdir()), "editor files in S")
    for folder in DIRS.values():
        directory = work / folder
        require(directory.resolve() == directory, "linked log directory")
        names = {p.name for p in directory.iterdir()
                 if p.name.startswith(("type", "scroll", "startup", "open", "warmup"))}
        indexed = {f"{kind}-{r}.log" for r in range(1, 4) for kind in FRAMES}
        if editor:
            require(indexed <= names <= indexed | {"startup.log", "open.log"}, "editor logs")
        else:
            require(not names, "editor logs in S")
    if not editor:
        return []
    for lines in (5000, 10000):
        data = read(work / f"{lines}.ts", 2 << 20)
        require(data.endswith(b"\n") and data.count(b"\n") == lines, "wrong editor source")
    rows = [decode(line) for line in read(index).splitlines()]
    require(len(rows) == 12, "expected 12 attempts")
    return rows


def reconcile(work, targets, prepared, events, reports):
    """Use the absolute --work path and independent expected preparation and targets.

    Each role maps to an executable, revision and run_id in targets and its own
    parsed report in reports. The caller checks binaries and project sessions.
    """
    require(work.is_absolute() and work.resolve() == work, "expected private work path")
    require(targets.keys() == reports.keys() == set(ROLES)
            and reports[ROLES[0]] is not reports[ROLES[1]], "missing or reused role")
    for target in targets.values():
        require(Path(target["executable"]).is_absolute(), "expected absolute executable")
    invocation = prepared["invocation"]
    require(prepared.keys() == {"event", "condition", "mode", "input", "invocation"}
            and prepared["event"] == "prepared" and prepared["condition"] in ("E", "S")
            and prepared["mode"] in ("off", "on") and Path(prepared["input"]).is_absolute()
            and type(invocation) is int and 1 <= invocation <= 32, "invalid preparation")
    editor = prepared["condition"] == "E"
    require(len(events) == (150 if editor else 2), "incomplete or extra children")
    exact(events[0], prepared, "wrong preparation")
    rows = evidence(work, editor)
    schedule = list(order(work)) if editor else []
    schedule.append(("search", ROLES[0], 1, 1, prepared["input"]))
    samples = {role: defaultdict(list) for role in ROLES}
    sessions, pids = [], set()
    for seq, (kind, role, r, pos, source) in enumerate(schedule, 1):
        launch = events[2 * seq - 1]
        pid = launch["pid"]
        require(type(pid) is int and 0 < pid <= 2**31 - 1 and pid not in pids, "child PID")
        pids.add(pid)
        identity = dict(invocation=invocation, sequence=seq, role=role,
                        executable=targets[role]["executable"], pid=pid, session=kind,
                        input=source, round=r, position=pos)
        exact(launch, dict(event="launch", **identity), f"unexpected launch {seq}")
        if kind == "search":
            break
        done = events[2 * seq]
        expected = dict(event="complete", success=True, **identity)
        if kind in ("open", "type", "scroll"):
            expected["milestone"] = "first_highlight"
        if kind in TIMED:
            value = done["value_ms"]
            require(number(value), "invalid launch timing")
            expected["value_ms"] = value
            samples[role][TIMED[kind]].append(value)
        if kind in FRAMES:
            expected.update(samples_ms=done["samples_ms"], missed=done["missed"])
        exact(done, expected, f"unexpected completion {seq}")
        if kind in FRAMES:
            sessions.append(bind_frames(work, targets[role], done, rows[len(sessions)], samples[role]))
    for role in ROLES:
        check_report(reports[role], samples[role])
    return sessions

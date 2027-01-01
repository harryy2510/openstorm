"""Reconcile one complete paired invocation after T165 checks its editor prefix."""
from pathlib import Path
import sys

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "find-isolation"))
import git_ready
import visits
import measure as m
from compare import rank
from sources import require

ROLES = ("candidate", "baseline")
DIR = dict(zip(ROLES, ("pr", "main")))
QUANTILES = {m.PICKER[0]: 50, m.PICKER[1]: 99, m.HIT: 50}


def once(seen, kind, value):
    identity = kind, value
    require(identity not in seen, "reused " + kind)
    seen.add(identity)


def timing(value):
    # Event::probe_ms starts with whole microseconds.
    return (type(value) in (float, int) and 0 <= value < 180_000
            and round(value * 1000) / 1000 == value)


def exact(event, expected):
    require(type(event) is dict and event == expected and all(
        type(event[key]) is type(value) for key, value in expected.items()), "wrong child record")


def child(launch, complete, expected, seen, size):
    pid = launch["pid"]
    require(type(pid) is int and 0 < pid < 2**32, "invalid child PID")
    once(seen, "pid", pid)
    exact(launch, dict(expected, event="launch", pid=pid))
    samples = complete["samples_ms"]
    require(type(samples) is list and len(samples) == size and all(map(timing, samples)),
            "invalid raw search samples")
    exact(complete, dict(expected, event="complete", pid=pid, success=True, samples_ms=samples))
    return samples


def report(path, condition, pickers, hits, seen):
    raw = m.read(path, 1 << 20)
    once(seen, "report", m.digest(raw))
    data = m.decode(raw)
    require(data["host"] == "macos-aarch64" and data["paired_launches"] is (condition == "E"),
            "wrong host or probe type")
    samples, metrics = data["samples"], data["metrics"]
    if condition == "S":
        require(samples.keys() == metrics.keys() == QUANTILES.keys(), "unexpected probe metrics")
    # The report pools the 300 individual queries, not the three session ranks.
    pool = [value for row in pickers for value in row]
    for key, pct in QUANTILES.items():
        values = samples[key]
        sessions = hits if key == m.HIT else [rank(row, pct) for row in pickers]
        require(values == sessions and all(map(timing, values)) and timing(metrics[key])
                and metrics[key] == rank(hits if key == m.HIT else pool, pct),
                "search report does not match child samples")


def worker(work, slot, number, ticket, pid, hit, seen, journal):
    folder = work / DIR[slot["role"]]
    index = slot["round"] - 1
    entry = dict(slot, ticket=ticket, pid=pid, logs={})
    journal.append(entry)
    raw = m.read(folder / f"find-in-files-{index}.log", 65536)
    entry["log_hash"] = m.digest(raw)
    m.records(raw, entry["logs"])
    # Preserve the numeric counters even when overlap invalidates this launch.
    costs = m.costs({m.HIT: hit}, entry["logs"])
    entry["ready"] = git_ready.decode(raw)
    once(seen, "Find log", entry["log_hash"])
    picker = m.read(folder / f"search-{index}.log", 65536)
    # Ordinary pickers can have identical empty stderr.
    require(b"find_" not in picker and b"isolated_git_ready" not in picker, "Find in picker log")
    path = work / f"visits-{number}.txt"
    entry["sidecar_hash"] = m.digest(m.read(path, 4 << 20))
    once(seen, "sidecar", entry["sidecar_hash"])
    sidecar = visits.decode(path, ticket, slot["mode"], entry["logs"])
    require(sidecar["pid"] == pid, "wrong Find worker PID")
    return dict(slot, costs=costs, sidecar=sidecar)


def decode(work, events, reports, *, invocation, condition, mode, app, fixture, tickets, seen, journal):
    """Supply preparation and the search suffix, and expected values from argv.

    reports maps roles to --out and --base-out paths. Share seen across calls.
    Keep the caller's numeric journal on error. Never return partial slots.
    """
    require(type(invocation) is int and 1 <= invocation <= 32 and condition in ("E", "S")
            and mode in ("on", "off") and len(tickets) == 6 and len(events) == 25
            and reports.keys() == set(ROLES) and all(p.is_absolute() for p in (work, app, fixture)),
            "incomplete invocation")
    once(seen, "invocation", invocation)
    exact(events[0], dict(event="prepared", invocation=invocation, input=str(fixture),
                          condition=condition, mode=mode))
    slots = []
    pickers = {role: [] for role in ROLES}
    hits = {role: [] for role in ROLES}
    for i, ticket in enumerate(tickets):
        require(type(ticket) is int and 0 < ticket < 2**64, "invalid ticket")
        once(seen, "ticket", ticket)
        index, side = divmod(i, 2)
        role = ROLES[side ^ (index % 2)]
        slot = dict(invocation=invocation, round=index+1, position=side+1, role=role)
        common = dict(slot, executable=str(app), input=str(fixture))
        sequence = (74 if condition == "E" else 0) + 2*i + 1
        search, results, find, first = events[1+4*i:5+4*i]
        pickers[role].append(child(search, results, dict(common, sequence=sequence,
                                  session="search"), seen, 100))
        expected = dict(common, sequence=sequence+1, session="find_in_files", ticket=str(ticket),
                        mode=mode, sidecar=str(work/f"visits-{i+1}.txt"))
        hit = child(find, first, expected, seen, 1)
        hits[role].extend(hit)
        slots.append(worker(work, dict(slot, mode=mode), i+1, ticket, find["pid"], hit, seen, journal))
    for role in ROLES:
        report(reports[role], condition, pickers[role], hits[role], seen)
    return slots

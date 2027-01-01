"""Bind a disposable Find sidecar to one launch before scheduling its rows."""
import json
from pathlib import Path
import re
import sys

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "find-paths"))
from measure import HIT, LOGS, OPS, body, costs, read, records, require
from pairs import IDS
from sources import Invalid

LIMIT = 4 << 20
OPERATIONS = ("metadata", *OPS)


def numbers(row, size):
    require(type(row) is list and len(row) == size and
            all(type(n) is int and 0 <= n < 2**64 for n in row), "invalid visit fields")
    return row


def unpack(path, logs):
    raw = read(Path(path), LIMIT)
    require(len(raw) <= LIMIT and raw.endswith(b"\n") and raw.count(b"\n") == 6
            and b"\r" not in raw, "unexpected sidecar records")
    lines = raw.split(b"\n")
    for name, line in zip(LOGS, lines[3:6]):
        require(len(line) < 2048 and re.fullmatch(name.encode() + rb"( [a-z_]+=[0-9]{1,12})+", line),
                "unexpected sidecar text")
    bound = {}
    records(b"\n".join(lines[3:6]), bound)
    require(bound == logs, "wrong worker log")
    costs({HIT: [bound["find_stages"]["first_hit_us"] / 1000]}, bound)

    # The writer emits unsigned decimal arrays, never strings or signed zero.
    require(all(re.fullmatch(rb"[0-9, \[\]]+", line) for line in lines[:3]), "invalid array text")
    try:
        header, ids, rows = map(json.loads, lines[:3])
    except (ValueError, RecursionError):
        raise Invalid("malformed visit arrays") from None
    return header, ids, rows, bound


def check_rows(rows, ids, quantum, worker, deadline):
    user = system = inner_span = 0
    for i, file in enumerate(ids):
        n = len(body(file))
        for j, (op, requested, returned) in enumerate(((3, 0, n), (0, 0, 0), (1, n+1, n), (2, 1, 0))):
            row = numbers(rows[4*i+j], 15)
            require(row[:6] == [i+1, file, op, requested, returned, 0], "changed operation")
            elapsed, u0, s0, e0, u1, s1, e1, outer, gap = row[6:]
            require(e0 == e1 == 0 and user <= u0 <= u1 and system <= s0 <= s1 and elapsed <= outer
                    and (i or j or gap == 0), "invalid nested clocks")
            require(not any(t % quantum for t in (u0, s0, u1, s1)), "off CPU quantum")
            require(max(u1-u0, s1-s0) < outer + quantum and
                    (u1-u0) + (s1-s0) < outer + 2 * quantum, "operation CPU exceeds outer duration")
            user, system = u1, s1
            inner_span += gap + elapsed
    require(inner_span <= deadline, "inner span outside first hit")

    # The worker delta is truncated once. Each cumulative CPU component
    # can overstate its own delta by less than a quantum at the first sample.
    du, ds = user - rows[0][7], system - rows[0][8]
    upper = worker["thread_cpu_us"] * 1000 + 999
    require(max(du, ds) < upper + quantum and du + ds < upper + 2 * quantum,
            "visit CPU exceeds worker")


def check_totals(rows, totals, io):
    for j, (op, total) in enumerate(zip(OPERATIONS, totals)):
        if j:
            require(total // 1000 == io[op+"_total_us"], "rounded operation total")
            maximum = io[op+"_max_us"]
            first = io[op+"_first_max_visit"]
            # Even off, the first maximum must be possible. Every earlier
            # visit costs at least one ns less than the unrounded peak.
            cap = min(total, maximum * 1000 + 999)
            require(total <= cap * len(IDS) - (first - 1), "impossible first maximum")
        if rows:
            outer = [r[13] for r in rows[j::4]]
            require(sum(outer) == total, "raw operation total")
            if j:
                peak = max(outer)
                require(peak // 1000 == maximum and outer.index(peak)+1 == first,
                        "wrong first maximum")


def bind(path, ticket, mode, logs):
    """Use T146's parsed logs. Return raw checked rows and an inclusive deadline."""
    header, ids, rows, bound = unpack(path, logs)
    (key, enabled, pid, tid, resolution, quantum, overflow, first, hits, cancelled,
     truncated, results, us, tail, metadata, opening, initial, eof, aggregate) = numbers(header, 19)
    require(mode in ("on", "off") and type(ticket) is int and key == ticket > 0
            and enabled == int(mode == "on") and 0 < pid < 2**32 and (tid > 0) == bool(enabled),
            "unbound launch")
    require(resolution > 0 and quantum == 1000 and not overflow, "invalid clock or overflow")
    worker, stage, io = (bound[name] for name in LOGS)
    hit = stage["first_hit_us"]
    require(numbers(ids, 2501) == IDS and first == IDS[-1] == 10250 and us == hit
            and hits == results == cancelled == 1 and not truncated, "changed traversal")

    deadline = min(hit * 1000 + 999, worker["elapsed_us"] * 1000 + 999 - tail)
    require(hit * 1000 <= deadline, "callback outside worker")
    require(metadata + aggregate <= deadline, "outer costs outside first hit")
    require(metadata // 1000 == stage["metadata_us"] and opening + initial + eof == aggregate
            and aggregate // 1000 == stage["open_read_us"], "changed stage totals")
    require(type(rows) is list and len(rows) == enabled * 10004, "wrong visit count")
    if enabled:
        check_rows(rows, ids, quantum, worker, deadline)
    check_totals(rows, (metadata, opening, initial, eof), io)
    return dict(pid=pid, tid=tid, resolution_ns=resolution, ids=ids, callback_return_ns=tail,
                rows=rows, quantum_ns=quantum, deadline_ns=deadline)

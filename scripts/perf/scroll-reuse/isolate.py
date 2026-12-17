"""One Mac, fresh processes. No estimates of GPU or instrumentation overhead."""
from collections import Counter, defaultdict
from copy import deepcopy
import hashlib
import json
import math
import os
from pathlib import Path
import runpy
import selectors
from statistics import median
import subprocess
import sys
import time
import unittest

native = runpy.run_path(str(Path(__file__).parent.parent / "native-scroll/pairs.py"))
need = native["need"]
out = Path("evidence")
sources = {"A": "0955c401ab4ff67cc9bfe87458005a4f03621763",
           "B": "294326bbce595180d01e0ad97c4cfcf3101b7e6d"}
pairs = "UR RU RR UU AR RA AA".split()


def guard(repo, fork, branch, event, action, base, attempt):
    return (repo == fork == "harryy2510/openstorm" and branch == "agent/T131-scroll-reuse"
            and (event, action, base, attempt) == ("pull_request", "opened", "main", "1"))


def schedule():
    for block, order in enumerate([pairs, pairs[::-1]]):
        for pair in order:
            for mode in (["on", "off"] if not block else ["off", "on"]):
                for position, side in enumerate(pair):
                    yield [block, pair, mode, position, side]


def expected(i):
    block, rest = divmod(i, 28)
    need(block in (0, 1))
    pair = ["UR", "RU", "RR", "UU", "AR", "RA", "AA"][rest // 4 if not block else 6 - rest // 4]
    return [block, pair, ("on", "off")[block ^ (rest // 2 % 2)], i % 2, pair[i % 2]]


def check_slot(i, meta, pins, seen):
    need(meta["order"] == expected(i))
    _, _, mode, _, side = expected(i)
    key = "A" if side == "A" else "B"
    need(meta["slot"] == i and meta["enabled"] is (mode == "on"))
    need(meta["source"] == sources[key] and meta["exe"] == pins[key])
    need(meta["fixture"] == pins["10000.ts"] and pins["A"] != pins["B"])
    pid = meta["pid"]
    need(type(pid) is int and pid > 0 and pid not in seen)
    seen.add(pid)
    u, r = meta["selection"]
    need([u > 0, r > 0] == [side == "U", side == "R"] and min(u, r) >= 0)


def digest(path):
    with path.open("rb") as f:
        return hashlib.file_digest(f, "sha256").hexdigest()


def unique(rows):
    need(len(dict(rows)) == len(rows))
    return dict(rows)


def read_frames(proc):
    deadline = time.monotonic() + 120
    data = b""
    events = []
    with selectors.DefaultSelector() as selector:
        selector.register(proc.stdout, selectors.EVENT_READ)
        while len(events) < 3:
            need(selector.select(deadline - time.monotonic()))
            chunk = os.read(proc.stdout.fileno(), 65536)
            need(chunk and len(data) + len(chunk) < 128000)
            data += chunk
            while b"\n" in data:
                line, data = data.split(b"\n", 1)
                if line.startswith(b"openstorm-perf "):
                    events.append(json.loads(line.split(b" ", 1)[1], object_pairs_hook=unique))
    first, frames, end = events
    need(first == {"event": "first_highlight"} and end == {"event": "end"})
    need(set(frames) == {"event", "samples_us", "missed"} and frames["event"] == "scroll")
    need(frames["samples_us"] and len(frames["samples_us"]) + frames["missed"] == 1000)
    need(all(type(v) is int and v >= 0 for v in frames["samples_us"] + [frames["missed"]]))
    return events


def launch(i, order, pins, seen):
    tmp = Path(os.environ["RUNNER_TEMP"])
    path = tmp / f"slot-{i}.json"
    side = order[-1]
    exe, fixture = tmp / ("A" if side == "A" else "B"), tmp / "10000.ts"
    meta = dict(slot=i, order=order, exe=digest(exe), fixture=digest(fixture))
    dest = out / f"{i:02}.json"
    dest.write_text(json.dumps(meta))
    need(not path.exists() and order == expected(i))
    env = dict(os.environ, OPENSTORM_PERF="scroll", REUSE_PATH=side,
               OPENSTORM_SCROLL_WORK=order[2], OPENSTORM_SCROLL_OUTPUT=str(path), REUSE_SLOT=str(i))
    proc = subprocess.Popen([exe, fixture], env=env, stdin=subprocess.DEVNULL,
                            stdout=subprocess.PIPE, stderr=subprocess.DEVNULL)
    try:
        events = read_frames(proc)
    finally:
        proc.kill()
        proc.wait()
    meta.update(pid=proc.pid, frames=events)
    dest.write_text(json.dumps(meta))
    need(path.stat().st_size <= 4000000)
    data = json.loads(path.read_bytes(), object_pairs_hook=unique)
    need(data["slot"] == str(i) and data["pid"] == proc.pid)
    meta.update({k: data[k] for k in ("enabled", "source", "selection")})
    dest.write_text(json.dumps(dict(meta, trace=data), separators=(",", ":")))
    check_slot(i, meta, pins, seen)
    need(meta["exe"] == digest(exe) and meta["fixture"] == digest(fixture))
    return data, events[1]


def geometry(row, span, canvas):
    x, y, width, height, scale, start, end = row
    need(all(math.isfinite(n) for n in row) and scale > 0)
    need([width, height] == [800, 550] and row[:5] == canvas and [start, end] == span)


def reconcile(data, frames, side, canvas):
    enabled = data["enabled"]
    steps = native["reconcile"](data, [[v / 1000 for v in frames["samples_us"]], frames["missed"]], enabled)
    need(data["initial"])
    for row in data["initial"]:
        geometry(row, [0, 36], canvas)
    for row in data["terminal"]:
        geometry(row, data["clamp"], canvas)
    for s in steps:
        for span in (s["before"], s["after"]):
            need(span[1] == min(span[0] + 36, 10001))
        actual = s["actual"]
        if s["state"] != "miss":
            geometry(actual[-1], s["after"], canvas)
            actual = actual[:-1]
        for row in actual:
            geometry(row, s["before"], canvas)
        for events, counts in zip(s["events"], (s["gap_jobs"], s["jobs"]), strict=True):
            need(all(type(e) is bool for e in events) and [events.count(False), events.count(True)] == counts)
        if not enabled:
            need(s["palettes"] == [[], []])
        elif s["state"] != "miss":
            need(s["canvas"] == [800, 550] and len(s["palettes"][1]) == 1)
            need(s["text"] == s["gutter"])
            need(s["reused"] <= max(0, s["before"][1] - s["after"][0]))
        need(side == "R" or not s["reused"])
    if side == "R" and enabled:
        need(any(s["reused"] for s in steps))
    return steps


def reason(a, b, mode):
    if "miss" in (a["state"], b["state"]):
        return "miss"
    for k in ("before", "after"):
        if a[k] != b[k]:
            return k
    if mode == "on":
        for k in ("overlap", "events", "palettes"):
            if a[k] != b[k]:
                return k
        for lane, x, y in zip(("body", "gutter"), a["native"], b["native"], strict=True):
            # Requests and cache hits may differ by design. Match actual misses,
            # auxiliary lines, shaped runs/glyphs, glyph requests, raster and sprites.
            for k in (3, 9, 18, *range(23, 32)):
                if x[k] != y[k]:
                    return f"{lane}[{k}]"


def metrics(s, mode):
    values = {"elapsed": s["elapsed_ns"]}
    if mode == "on":
        values["cpu"] = s["cpu"]
        for unit, j, phases, residual in (("wall", 1, s["phases_ns"], s["residual_ns"]),
                                         ("cpu", 2, s["phase_cpu"], s["residual_cpu"])):
            platform, raster = (sum(lane[k+j] for lane in s["native"]) for k in (3, 18))
            sync, rows, paint = phases
            values.update({unit + "_" + name: n for name, n in zip(
                ("sync", "preparation", "platform", "paint", "raster", "residual"),
                (sync, rows - platform, platform, paint - raster, raster, residual))})
    return values


def compare(pair, records, ids, mode):
    left, right = records[::-1] if pair in ("RU", "RA") else records
    if not ids:
        return {"inconclusive": True}
    groups = defaultdict(list)
    differences = defaultdict(list)
    for i in ids:
        a, b = left[i], right[i]
        groups[a["state"] + "/" + b["state"]].append(i)
        before, after = metrics(a, mode), metrics(b, mode)
        for k in before:
            differences[k].append(after[k] - before[k])

    def summary(steps):
        times = sorted(steps[i]["elapsed_ns"] // 1000 for i in ids)
        return dict(p99_us=times[math.ceil(.99 * len(ids)) - 1],
                    late=sum(steps[i]["state"] == "late" for i in ids))

    return dict(control=summary(left), candidate=summary(right), states=groups,
                median_delta_ns={k: median(v) for k, v in differences.items()})


def analyze(slots, mode, control, interval):
    relevant = [control+"R", "R"+control, "RR", control*2]
    common = set(interval)
    result = {}
    exclusions = defaultdict(list)
    ref = slots[relevant[0]][0]
    for pair in relevant:
        left, right = slots[pair]
        excluded, matched = defaultdict(list), []
        for i in interval:
            why = reason(left[i], right[i], mode)
            if why:
                excluded[why].append(i)
            else:
                matched.append(i)
            mismatch = why or reason(ref[i], left[i], mode)
            if mismatch and i in common:
                exclusions[pair + ":" + mismatch].append(i)
                common.remove(i)
        result[pair] = dict(matched=matched, excluded=excluded, unmatched=len(interval)-len(matched),
                            **compare(pair, (left, right), matched, mode))
    shared = {p: compare(p, slots[p], sorted(common), mode) for p in relevant}
    return dict(pairs=result, common=sorted(common), excluded=exclusions, shared=shared)


def assess(blocks, control):
    values = []
    missing = False
    for block in blocks:
        if not block["common"]:
            missing = True
            continue
        def delta(pair):
            return block["shared"][pair]["median_delta_ns"]["elapsed"]
        spread = max(abs(delta("RR")), abs(delta(control*2)))
        values.append([delta(control+"R"), delta("R"+control), spread])
    ds = [x for a, b, _ in values for x in (a, b)]
    return dict(inconclusive=missing, reversal=bool(ds and min(ds) < 0 < max(ds)),
                repeats_beyond_spread=not missing and all(min(a, b) > spread for a, b, spread in values))


def report(records):
    for control in "UA":
        for label, interval in [("all", range(1000)), ("first", range(500)), ("last", range(500, 1000))]:
            results = {}
            for mode in ("on", "off"):
                blocks = [analyze(records[b, mode], mode, control, interval) for b in range(2)]
                results[mode] = dict(blocks=blocks, **assess(blocks, control))
            results["survives_off"] = all(v["repeats_beyond_spread"] for v in results.values())
            results["reversal"] = assess(results["on"]["blocks"] + results["off"]["blocks"], control)["reversal"]
            (out / f"R-minus-{control}-{label}.json").write_text(json.dumps(results))


def capture():
    env = os.environ
    event = json.loads(Path(env["GITHUB_EVENT_PATH"]).read_text())
    need(guard(env["GITHUB_REPOSITORY"], event["pull_request"]["head"]["repo"]["full_name"],
               env["GITHUB_HEAD_REF"], env["GITHUB_EVENT_NAME"], event["action"],
               env["GITHUB_BASE_REF"], env["GITHUB_RUN_ATTEMPT"]))
    pins = {k: v for v, k in (line.split() for line in (out / "builds.txt").read_text().splitlines())}
    seen, failures, records = set(), [], defaultdict(lambda: defaultdict(list))
    canvas = None
    for i, order in enumerate(schedule()):
        try:
            data, frames = launch(i, order, pins, seen)
            if canvas is None:
                canvas = data["initial"][0][:5]
            steps = reconcile(data, frames, order[-1], canvas)
            block, pair, mode, _, _ = order
            records[block, mode][pair].append(steps)
        except Exception as error:
            failures.append([i, type(error).__name__])
            (out / "failures.json").write_text(json.dumps(failures))
    need(not failures and len(seen) == 56)
    report(records)

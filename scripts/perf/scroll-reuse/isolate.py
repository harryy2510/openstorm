"""One Mac, fresh processes. No estimates of GPU or instrumentation overhead."""
from collections import defaultdict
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
        h = hashlib.sha256()
        for block in iter(lambda: f.read(1024 * 1024), b""):
            h.update(block)
        return h.hexdigest()


def unique(rows):
    need(len(dict(rows)) == len(rows))
    return dict(rows)


def safe_event(event):
    if not isinstance(event, dict):
        return {}
    name = event.get("event")
    saved = {"event": name if name in ("first_highlight", "scroll", "end") else "unexpected"}
    if type(event.get("missed")) is int:
        saved["missed"] = event["missed"]
    if isinstance(event.get("samples_us"), list):
        saved["samples_us"] = [v if type(v) is int else None for v in event["samples_us"][:1001]]
    return saved


def read_frames(proc, events):
    deadline = time.monotonic() + 120
    data = b""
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


def validate_frames(events):
    first, frames, end = events
    need(first == {"event": "first_highlight"} and end == {"event": "end"})
    need(set(frames) == {"event", "samples_us", "missed"} and frames["event"] == "scroll")
    need(frames["samples_us"] and len(frames["samples_us"]) + frames["missed"] == 1000)
    need(all(type(v) is int and v >= 0 for v in frames["samples_us"] + [frames["missed"]]))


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
    events = []
    try:
        read_frames(proc, events)
    finally:
        proc.kill()
        proc.wait()
        proc.stdout.close()
        meta.update(pid=proc.pid, frames=[safe_event(e) for e in events[:4]])
        dest.write_text(json.dumps(meta))
        # The producer emits a fixed numeric schema, revision and decimal slot.
        # Keep its bounded records even if D14 is malformed or incomplete.
        if path.exists() and path.stat().st_size <= 4000000:
            data = json.loads(path.read_bytes(), object_pairs_hook=unique)
            dest.write_text(json.dumps(dict(meta, trace=data), separators=(",", ":")))
        else:
            data = None
    validate_frames(events)
    need(data is not None)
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


def traced_rows(s):
    need(s["text"] == s["gutter"])
    n = s["after"][1] - s["after"][0]
    need(0 <= s["reused"] <= max(0, s["before"][1] - s["after"][0]))
    for lane in s["native"]:
        need(lane[0] == sum(s["text"]) == n - s["reused"])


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
            traced_rows(s)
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


class Controls(unittest.TestCase):
    def test_scroll_isolation_slots(self):
        workflow = Path(".github/workflows/scroll-reuse.yml").read_text()
        self.assertIn("on:\n  pull_request:\n    types: [opened]\n    branches: [main]", workflow)
        self.assertIn("""    if: >-
      github.repository == 'harryy2510/openstorm' &&
      github.event.pull_request.head.repo.full_name == github.repository &&
      github.head_ref == 'agent/T131-scroll-reuse' &&
      github.run_attempt == 1
""", workflow)
        args = ["harryy2510/openstorm"] * 2 + ["agent/T131-scroll-reuse", "pull_request",
                                            "opened", "main", "1"]
        self.assertTrue(guard(*args))
        for i in range(len(args)):
            self.assertFalse(guard(*args[:i], "wrong", *args[i+1:]))
        self.assertEqual(list(schedule()), [expected(i) for i in range(56)])
        pins = {"A": "a", "B": "b", "10000.ts": "f"}
        row = dict(order=expected(0), slot=0, source=sources["B"], selection=[28, 0],
                   pid=1, enabled=True, exe="b", fixture="f")
        seen = set()
        check_slot(0, row, pins, seen)
        self.assertRaises(ValueError, check_slot, 0, row, pins, seen)
        for k, v in dict(order=expected(1), slot=1, source=sources["A"], enabled=False,
                         exe="a", fixture="g", selection=[0, 28]).items():
            self.assertRaises(ValueError, check_slot, 0, dict(row, **{k: v}), pins, set())
        self.assertRaises(ValueError, check_slot, 1, row, pins, set())

    def test_partial_frames(self):
        bad = {"event": "scroll", "samples_us": [1]*1000, "missed": 1}
        self.assertRaises(ValueError, validate_frames, [{"event": "first_highlight"}, bad, {"event": "end"}])
        self.assertEqual(safe_event(dict(bad, path="/private")), bad)

    def test_scroll_isolation_canvas(self):
        canvas = [10, 20, 800, 550, 2]
        geometry(canvas + [0, 36], [0, 36], canvas)
        for bad in ([], [10, 20, 800, 576, 2], [10, 20, 800, 579, 2], [10, 20, 800, 550, 1]):
            self.assertRaises(ValueError, geometry, bad + [0, 36], [0, 36], canvas)
        self.assertRaises(ValueError, geometry, canvas + [0, 37], [0, 36], canvas)
        # Reuse T126's real reconciliation mutations (off work, missing steps,
        # explicit misses and zero-cost records).
        native["Controls"]("test_native_scroll_pairs").test_native_scroll_pairs()
        span = lambda i: [10*i, min(10*i + 36, 10001)]
        steps = [dict(index=i, before=span(i), after=span(i+1), actual=[canvas + span(i+1)],
                      native=[[0]*32, [0]*32], canvas=[0, 0], overlap=[[0, 0], [0, 0]],
                      phases_ns=[0]*3, phase_cpu=[0]*3, gap_jobs=[0]*2, jobs=[0]*2,
                      events=[[], []], palettes=[[], []], text=[0]*2, gutter=[0]*2,
                      cpu=0, clock_reads=0, reused=0, elapsed_ns=1000, residual_ns=1000)
                 for i in range(1000)]
        data = dict(enabled=False, overflow=False, initial=[canvas + span(0)], terminal=[],
                    steps=steps, clamp=span(1000))
        frames = dict(samples_us=[1]*1000, missed=0)
        reconcile(data, frames, "U", canvas)
        for actual in ([], [canvas + [10, 47]], [[10, 20, 800, 579, 2, 10, 46]]):
            steps[0]["actual"] = actual
            self.assertRaises((ValueError, IndexError), reconcile, data, frames, "U", canvas)

    def test_reuse_scroll_work(self):
        def replay(reused):
            lane = [0]*32
            lane[0], lane[3], lane[6], lane[12], lane[15], lane[22] = 38-reused, 10, 10, 10, 38, 28-reused
            lane[23] = lane[26] = lane[31] = 100
            native["exclusive"](lane)
            return dict(reused=reused, native=[lane, lane.copy()], state="on_time",
                        text=[10, 28-reused], gutter=[10, 28-reused],
                        before=[0, 38], after=[10, 48], overlap=[[0, 0], [28, 0]],
                        events=[[True, False], []], palettes=[[], [12]])
        base = replay(0)
        traced_rows(base)
        traced_rows(replay(28))
        self.assertRaises(ValueError, traced_rows, dict(replay(28), before=[0, 37]))
        self.assertIsNone(reason(base, replay(28), "on"))
        for k in (3, 18, 23, 26, 27, 31):
            for lane in (0, 1):
                changed = replay(0)
                changed["native"][lane][k] += 1
                self.assertIsNotNone(reason(base, changed, "on"))
        for change in (dict(events=[[False, True], []]), dict(palettes=[[], [13]]), dict(state="miss")):
            self.assertIsNotNone(reason(base, dict(base, **change), "on"))
        eof = dict(base, before=[9990, 10001], after=[10000, 10001], overlap=[[0, 0], [1, 0]])
        eof.update(native=[[0]*32, [0]*32], text=[0, 0], gutter=[0, 0], reused=1)
        traced_rows(eof)
        self.assertRaises(ValueError, traced_rows, dict(eof, reused=2))
        self.assertRaises(ValueError, traced_rows, dict(eof, reused=0))

    def test_scroll_isolation_traced_pairs(self):
        def series(scale):
            def lane(platform, platform_cpu, raster, raster_cpu):
                v = [0]*32
                v[0:6] = [36, 110*scale, 55*scale, 1, platform*scale, platform_cpu*scale]
                v[6] = v[12] = v[18] = v[23] = v[26] = 1
                v[15:18] = [36, 180*scale, 90*scale]
                v[19:21] = [raster*scale, raster_cpu*scale]
                v[22] = 35
                return v

            rows = []
            for i, ms in enumerate([4]*98 + [7, 10, 20]):
                elapsed = (ms + scale)*1_000_000 + 999
                if i == 0:  # Distinguish the median from a mean without changing the tail.
                    elapsed -= 10_000*scale
                rows.append(dict(
                    before=[10*i, 10*i+36], after=[10*i+10, 10*i+46],
                    overlap=[[0, 0], [26, 0]], events=[[], []], palettes=[[], [12]],
                    state="late" if ms + scale >= 9 else "on_time",
                    native=[lane(70, 30, 120, 60), lane(90, 50, 140, 80)],
                    elapsed_ns=elapsed, phases_ns=[100*scale, 500*scale, 800*scale],
                    residual_ns=elapsed - 1400*scale, cpu=1000*scale,
                    phase_cpu=[40*scale, 250*scale, 360*scale], residual_cpu=350*scale))
            return rows

        low, mid, high = series(1), series(2), series(3)
        slots = dict(UR=(low, mid), RU=(mid, low), AR=(high, mid), RA=(mid, high),
                     UU=(low, high), AA=(high, low), RR=(series(2), series(1)))
        # Both RR slots agree on the last color, but no other pair shares it.
        for rows in slots["RR"]:
            rows[100]["palettes"] = [[], [13]]
        unit = dict(elapsed=1_000_000, cpu=1000, wall_sync=100, wall_preparation=340,
                    wall_platform=160, wall_paint=540, wall_raster=260, wall_residual=998600,
                    cpu_sync=40, cpu_preparation=170, cpu_platform=80, cpu_paint=220,
                    cpu_raster=140, cpu_residual=350)
        # Expected control and candidate scales in report order, independent of launch order.
        expected = dict(UR=(1, 2), RU=(1, 2), AR=(3, 2), RA=(3, 2),
                        UU=(1, 3), AA=(3, 1), RR=(2, 1))
        for control, orders in [("U", ["UR", "RU", "UU", "RR"]), ("A", ["AR", "RA", "AA", "RR"])]:
            traced = analyze(slots, "on", control, range(101))
            off = analyze(slots, "off", control, range(101))
            self.assertEqual(traced["common"], list(range(100)))
            self.assertEqual(traced["excluded"], {"RR:palettes": [100]})
            self.assertEqual(off["common"], list(range(101)))
            for pair in orders:
                left, right = expected[pair]
                delta = {k: (right-left)*v for k, v in unit.items()}
                self.assertEqual(traced["pairs"][pair]["matched"], list(range(101)))
                for group, base, late in [("pairs", 10, 2), ("shared", 7, 1)]:
                    result = traced[group][pair]
                    self.assertEqual(result["median_delta_ns"], delta, pair)
                    self.assertEqual(off[group][pair]["median_delta_ns"], {"elapsed": delta["elapsed"]})
                    for side, scale in [("control", left), ("candidate", right)]:
                        self.assertEqual(result[side], dict(p99_us=(base+scale)*1000,
                                                           late=late + (scale > 1)), pair)
                states = traced["shared"][pair]["states"]
                self.assertEqual(states["on_time/on_time"], list(range(98)))
                if left == 1 or right == 1:
                    self.assertEqual(states["on_time/late" if left == 1 else "late/on_time"], [98])
                    self.assertEqual(states["late/late"], [99])
                else:
                    self.assertEqual(states["late/late"], [98, 99])

    def test_scroll_isolation_pairs(self):
        def series(delta):
            return [dict(state="on_time", before=[0, 36], after=[10, 46],
                         elapsed_ns=1000 + (delta if i < 300 else 0)) for i in range(1000)]
        a, b = series(0), series(500)
        rows = {"UR": (a, b), "RU": (b, a), "UU": (a, a), "RR": (b, b)}
        def block(stop=500):
            return analyze(rows, "off", "U", range(stop))
        def repeat(s):
            return assess([s, s], "U")["repeats_beyond_spread"]
        first = block()
        self.assertTrue(repeat(first))
        self.assertFalse(repeat(block(1000)))
        rows["UU"] = (a, b)
        self.assertFalse(repeat(block()))
        rows["RU"] = (a, b)
        self.assertTrue(assess([first, block()], "U")["reversal"])
        rows["RR"] = (b, [dict(s, state="miss") for s in b])
        empty = block()
        self.assertTrue(assess([first, empty], "U")["inconclusive"])
        self.assertEqual(empty["pairs"]["UR"]["matched"], list(range(500)))
        self.assertEqual(empty["common"], [])


if __name__ == "__main__":
    if sys.argv[1:] == ["capture"]:
        capture()
    else:
        unittest.main()

"""Audit the launch journal independently, then pair before splitting by lateness."""
from collections import Counter, defaultdict
from hashlib import sha256
import json
from math import ceil, isfinite
import os
from pathlib import Path
from statistics import median
import sys
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
from build import HERE, NATIVE, OUT, HOOK, SOURCE, edit, git, parents
from hooks import counters
sys.path.insert(0, str(NATIVE))
from pairs import need, reconcile

REPO = "harryy2510/openstorm"
GUARD = [REPO, REPO, "pull_request", "opened", "main", "agent/T130-scroll-syntax", "1"]
ORDERS = ["PM MP PP MM HM MH HH", "HH MH HM MM PP MP PM"]
MODES = [["on", "off"], ["off", "on"]]


def guard(actual):
    need(actual == GUARD)


def opening():
    env = os.environ
    event = json.loads(Path(env["GITHUB_EVENT_PATH"]).read_text())
    pr = event["pull_request"]
    guard([env["GITHUB_REPOSITORY"], pr["head"]["repo"]["full_name"], env["GITHUB_EVENT_NAME"],
           event["action"], pr["base"]["ref"], pr["head"]["ref"], env["GITHUB_RUN_ATTEMPT"]])
    need(pr["head"]["sha"] == env["REVIEWED"] == git("rev-parse", "HEAD").strip())
    keys = "GITHUB_RUN_ID GITHUB_RUN_ATTEMPT RUNNER_NAME RUNNER_ARCH RUNNER_OS ImageVersion REVIEWED"
    (OUT / "context.json").write_text(json.dumps(dict(sources=SOURCE, hook=HOOK,
        **{key: env[key] for key in keys.split()})))
    sample = Path(env["RUNNER_TEMP"]) / "phases.rs"
    sample.write_text((NATIVE / "counters.rs").read_text())
    counters(sample)


def plan():
    return [(f"{block}-{mode}-{pair}-{i}", side)
            for block in (0, 1) for mode in MODES[block]
            for pair in ORDERS[block].split() for i, side in enumerate(pair)]


def journal(order, binaries, fixture):
    need(set(binaries) == set(SOURCE) and len(set(binaries.values())) == 3)
    need(len(order) == len(plan()) == len(set(r[2] for r in order)))
    for (tag, side), row in zip(plan(), order):
        need(type(row[2]) is int and row[2] > 0)
        need(row == [tag, side, row[2], binaries[side], fixture])


def verify(row, trace, frame, digest):
    tag, side, pid = row[:3]
    need([trace["slot"], trace["revision"], trace["pid"]] == [tag, SOURCE[side], pid])
    need(trace["enabled"] is (tag.split("-")[1] == "on"))
    need(trace["run"] == os.environ["GITHUB_RUN_ID"] and trace["head"] == os.environ["REVIEWED"])
    need(frame == [tag, pid, {"event": "first_highlight"}, frame[3], digest])


def canvas(step, bounds):
    need(len(bounds) == 5 and all(isfinite(x) for x in bounds))
    need(bounds[2:4] == [800, 550] and bounds[4] > 0 and step["bounds"] == bounds)
    for span in (step["before"], step["after"]):
        need(span[1] == min(span[0] + 36, 10001))
    need(step["mounts"] or step["state"] == "miss")
    for seen, visible in step["mounts"]:
        need(seen == bounds and visible in (step["before"], step["after"]))
    if step["state"] != "miss":
        need(step["mounts"][-1][1] == step["after"])


def phases(v, d):
    need(len(d) == 17 and all(type(n) is int and n >= 0 for n in d))
    need(d[0] == d[9] == v[3] and d[3] == d[6] + d[0])
    need(bool(v[3]) == bool(d[12]) == bool(d[13]) and bool(d[14]) == bool(v[31]))
    for j in range(0, 12, 3):
        need(d[j] or not any(d[j+1:j+3]))
    for k in (1, 2):
        need(v[9+k] <= d[9+k] and d[9+k] + v[12+k] <= v[6+k])
        need(sum(d[k:9:3]) <= v[12+k])


def enrich(step, enabled):
    for events, counts in zip(step["events"], (step["gap_jobs"], step["jobs"]), strict=True):
        need(all(type(x) is bool for x in events))
        need([events.count(False), events.count(True)] == counts)
    need(len(step["palette"]) == 2)
    if not enabled:
        need(step["palette"] == [0, 0])
    elif step["state"] != "miss":
        need(step["canvas"] == [800, 550] and step["palette"][1])
    metrics = {"elapsed": step["elapsed_ns"]}
    work = dict(overlap=step["overlap"], events=step["events"], colors=step["palette"],
                rows=[step["text"], step["gutter"]])
    for lane, v, d in zip(("body", "gutter"), step["native"], step["details"], strict=True):
        phases(v, d)
        for key, value in zip(("input", "runs", "glyphs", "attributed", "tabs"), d[12:]):
            work[lane + "_" + key] = value
        work[lane + "_work"] = [v[3], v[9], v[18], *v[21:]]
        for k, unit in enumerate(("wall", "cpu"), 1):
            values = [v[k]-v[3+k], v[3+k]-v[6+k], v[6+k]-d[9+k]-v[12+k],
                      d[9+k]-v[9+k], v[9+k], *d[k:9:3], v[12+k]-sum(d[k:9:3])]
            for name, value in zip("lookup platform inner attr space line extract emit other".split(), values):
                metrics[f"{unit}_{lane}_{name}"] = value
    for k, (unit, fields, residual) in enumerate((
            ("wall", "phases_ns", "residual_ns"), ("cpu", "phase_cpu", "residual_cpu")), 1):
        sync, rows, paint = step[fields]
        raster = sum(v[18+k] for v in step["native"])
        other = rows - sum(v[k] for v in step["native"])
        for name, value in zip(("sync", "preparation", "paint", "raster", "residual"),
                               (sync, other, paint-raster, raster, step[residual])):
            metrics[f"{unit}_{name}"] = value
    return (work if enabled else {}, metrics if enabled else {"elapsed": step["elapsed_ns"]}, step["state"])


def eligible(sides):
    excluded = defaultdict(list)
    matched = []
    for i, group in enumerate(zip(*sides, strict=True)):
        why = {key for key, value in group[0][0].items() if any(s[0][key] != value for s in group)}
        if any(s[2] == "miss" for s in group):
            why.add("miss")
        for reason in sorted(why):
            excluded[reason].append(i)
        if not why:
            matched.append(i)
    return dict(ordinals=matched, excluded=excluded, inconclusive=not matched)


def summarize(left, right, ids):
    if not ids:
        return {"inconclusive": True}
    def stats(side):
        times = sorted(side[i][1]["elapsed"] for i in ids)
        return dict(p99_ns=times[ceil(.99 * len(ids))-1], late=sum(side[i][2] == "late" for i in ids))
    return dict(control=stats(left), candidate=stats(right),
                states=Counter(left[i][2] + "/" + right[i][2] for i in ids),
                delta_ns={k: median(right[i][1][k]-left[i][1][k] for i in ids)
                          for k in left[ids[0]][1]})


def conclusion(rows):
    if any(v is None for group in rows for v in group):
        return "inconclusive"
    effects = [x for a, b, _, _ in rows for x in (a, b)]
    if min(effects) < 0 < max(effects):
        return "reversal"
    if all(min(a, b) > max(abs(c), abs(d)) for a, b, c, d in rows):
        return "positive excess beyond controls"
    return "no consistent excess beyond controls"


def compare_block(slots):
    common = eligible([s for pair in slots.values() for s in pair])
    result = {"common": common}
    for pair, launches in slots.items():
        sides = launches[::-1] if pair in ("MP", "MH") else launches
        matches = eligible(sides)
        result[pair] = dict(matches, paired=summarize(*sides, matches["ordinals"]),
                            shared=summarize(*sides, common["ordinals"]))
    return result


def verdicts(comparisons):
    summary = {}
    for base in ("P", "H"):
        rows = {"on": [], "off": []}
        for block in (0, 1):
            for mode in rows:
                result = comparisons[block, mode]
                rows[mode].append([result[p]["shared"].get("delta_ns", {}).get("elapsed")
                                   for p in (base+"M", "M"+base, base*2, "MM")])
        summary["M-"+base] = dict(on=conclusion(rows["on"]), off=conclusion(rows["off"]),
                                  both=conclusion(rows["on"] + rows["off"]))
    return summary


def report():
    binaries = {name: digest for digest, name in map(str.split, (OUT / "builds.txt").read_text().splitlines())}
    fixture = (OUT / "fixture.sha256").read_text()
    need(sha256((Path(os.environ["RUNNER_TEMP"]) / "10000.ts").read_bytes()).hexdigest() == fixture)
    order = json.loads((OUT / "order.json").read_text())
    journal(order, binaries, fixture)
    bounds = None
    comparisons = {}
    for block in range(2):
        for mode in MODES[block]:
            slots = {}
            for pair in ORDERS[block].split():
                sides = []
                for _ in range(2):
                    row = order.pop(0)
                    tag = row[0]
                    raw = (OUT / f"{tag}.json").read_bytes()
                    data = json.loads(raw)
                    frame = json.loads((OUT / f"{tag}.frames").read_text())
                    verify(row, data, frame, sha256(raw).hexdigest())
                    steps = reconcile(data, frame[3], mode == "on")
                    if mode == "on":
                        for event in (0, 1):
                            need(any(s["jobs"][event] + s["gap_jobs"][event] for s in steps))
                    if bounds is None:
                        bounds = steps[0]["bounds"]
                    need(data["terminal"][0] == bounds)
                    for seen, visible in data["terminal"][1]:
                        need(seen == bounds and visible == data["clamp"])
                    for step in steps:
                        canvas(step, bounds)
                    sides.append([enrich(s, mode == "on") for s in steps])
                slots[pair] = sides
            result = compare_block(slots)
            comparisons[block, mode] = result
            (OUT / f"{block}-{mode}.comparison").write_text(json.dumps(result))
    summary = verdicts(comparisons)
    (OUT / "summary.json").write_text(json.dumps(summary, indent=2))


class Controls(unittest.TestCase):
    def test_syntax_scroll_sources(self):
        parents(git("show", "-s", "--format=%P", SOURCE["M"]).split())
        for wrong in ([SOURCE["H"], SOURCE["P"]], [SOURCE["H"], git("rev-parse", SOURCE["M"]+"^2").strip()],
                      [SOURCE["P"], SOURCE["H"]]):
            self.assertRaises(ValueError, parents, wrong)
        path = Path(os.environ["RUNNER_TEMP"]) / "syntax-sites"
        path.write_text("aa")
        for token in ("x", "a"):
            self.assertRaises(ValueError, edit, path, token, "")

    def test_scroll_isolation_slots(self):
        guard(GUARD)
        for i in range(len(GUARD)):
            self.assertRaises(ValueError, guard, GUARD[:i] + ["wrong"] + GUARD[i+1:])
        workflow = (HERE.parents[2] / ".github/workflows/scroll-syntax.yml").read_text()
        for rule in ("types: [opened]", "branches: [main]", f"github.repository == '{REPO}'",
                     "github.event.pull_request.head.repo.full_name == github.repository",
                     "github.head_ref == 'agent/T130-scroll-syntax'", "github.run_attempt == 1"):
            self.assertIn(rule, workflow)
        order = [[t, s, i+1, s, "fixture"] for i, (t, s) in enumerate(plan())]
        binaries = {s: s for s in SOURCE}
        journal(order, binaries, "fixture")
        for bad in (order[:-1], order[::-1], [order[1]] + order[1:]):
            self.assertRaises(ValueError, journal, bad, binaries, "fixture")
        for i in (0, 1, 3, 4):
            bad = order[0].copy()
            bad[i] = "wrong"
            self.assertRaises(ValueError, journal, [bad] + order[1:], binaries, "fixture")
        slot = order[0][0]
        trace = dict(slot=slot, revision=SOURCE["P"], enabled=True, pid=1,
                     run=os.environ["GITHUB_RUN_ID"], head=os.environ["REVIEWED"])
        frame = [slot, 1, {"event": "first_highlight"}, [], "hash"]
        verify(order[0], trace, frame, "hash")
        for key in trace:
            self.assertRaises(ValueError, verify, order[0], trace | {key: False}, frame, "hash")
        self.assertRaises(ValueError, verify, order[0], trace, frame, "wrong")

    def test_scroll_isolation_canvas(self):
        b = [0, 24, 800, 550, 2]
        s = dict(bounds=b, before=[0, 36], after=[10, 46], mounts=[[b, [10, 46]]], state="late")
        canvas(s, b)
        for change in (dict(mounts=[]), dict(after=[10, 47]), dict(bounds=b[:4]+[1]),
                       dict(mounts=[[b, [10, 45]]]), dict(bounds=b[:3]+[576, 2]),
                       dict(bounds=b[:3]+[579, 2])):
            self.assertRaises(ValueError, canvas, s | change, b)

    def test_syntax_scroll_phases(self):
        v = [1, 99, 90, 1, 85, 82, 1, 80, 75, 1, 5, 4, 1, 40, 30] + [0]*16 + [4]
        d = [1, 10, 7, 2, 10, 7, 1, 15, 11, 1, 20, 12, 42, 4, 1, 9, 8]
        phases(v, d)
        for i, n in ((0, 0), (1, 16), (2, 13), (4, -1), (10, 41), (11, 3)):
            self.assertRaises(ValueError, phases, v, d[:i] + [n] + d[i+1:])

    def test_syntax_scroll_identity(self):
        lane = [1, 99, 90, 1, 85, 82, 1, 80, 75, 1, 5, 4, 1, 40, 30] + [0]*16 + [4]
        d = [1, 10, 7, 2, 10, 7, 1, 15, 11, 1, 20, 12, 42, 4, 1, 9, 8]
        step = dict(native=[lane, lane], details=[d, d], events=[[], [False, True]], gap_jobs=[0,0],
                    jobs=[1,1], palette=[1,2], canvas=[800,550], overlap=[], text=[1,0], gutter=[1,0],
                    phases_ns=[0,200,0], phase_cpu=[0,200,0], residual_ns=1, residual_cpu=1,
                    state="on_time", elapsed_ns=201)
        def excluded(change, reason):
            pair = [[enrich(s, True)] for s in (step, step | change)]
            self.assertEqual(eligible(pair)["excluded"], {reason: [0]})
        for j, name in enumerate(("body", "gutter")):
            for k, key in enumerate(("input", "runs", "glyphs", "attributed", "tabs"), 12):
                details = [d.copy(), d.copy()]
                details[j][k] += 1
                excluded(dict(details=details), name + "_" + key)
        excluded(dict(palette=[2,1]), "colors")
        excluded(dict(events=[[], [True, False]]), "events")

    def test_scroll_isolation_pairs(self):
        a = [({}, {"elapsed": 1}, "on_time"), ({}, {}, "miss")]
        b = [({}, {"elapsed": 8}, "late"), ({}, {}, "miss")]
        ids = eligible([a, b])["ordinals"]
        self.assertEqual(ids, [0])
        self.assertEqual(summarize(b, a, ids)["delta_ns"]["elapsed"], -7)
        self.assertTrue(eligible([a[1:], b[1:]])["inconclusive"])
        self.assertEqual(conclusion([[5, -2, 1, 1]]), "reversal")
        self.assertEqual(conclusion([[5, 2, -3, 1]]), "no consistent excess beyond controls")
        self.assertEqual(conclusion([[5, 2, 1, 1], [None]*4]), "inconclusive")

    def test_scroll_isolation_pairs_launch_order(self):
        def launch(ns):
            return [({}, {"elapsed": ns}, "on_time")]

        times = {"P": 10, "H": 10, "M": 15}
        drift = {"PP": -1, "HH": 2, "MM": -3}
        comparisons = {}
        launches = {}
        for block in (0, 1):
            for mode in MODES[block]:
                slots = {pair: [launch(times[pair[0]]), launch(times[pair[1]] + drift.get(pair, 0))]
                         for pair in ORDERS[block].split()}
                launches[block, mode] = slots
                result = compare_block(slots)
                comparisons[block, mode] = result
                for pair, delta in dict(PM=5, MP=5, HM=5, MH=5, **drift).items():
                    for group in ("paired", "shared"):
                        with self.subTest(block=block, mode=mode, pair=pair, group=group):
                            self.assertEqual(result[pair][group]["delta_ns"]["elapsed"], delta)

        positive = "positive excess beyond controls"
        stable = dict(on=positive, off=positive, both=positive)
        self.assertEqual(verdicts(comparisons), {"M-P": stable, "M-H": stable})
        for key, slots in launches.items():
            block, mode = key
            for pair in ("PM", "MP", "HM", "MH"):
                with self.subTest(block=block, mode=mode, pair=pair):
                    reversed_pair = slots[pair].copy()
                    reversed_pair[pair.index("M")] = launch(5)
                    changed_block = compare_block(slots | {pair: reversed_pair})
                    changed = verdicts(comparisons | {key: changed_block})
                    expected = {"M-P": stable, "M-H": stable}
                    expected["M-" + pair.replace("M", "")] = stable | {mode: "reversal", "both": "reversal"}
                    self.assertEqual(changed, expected)


if __name__ == "__main__":
    if sys.argv[1:] == ["guard"]:
        opening()
    elif sys.argv[1:] == ["report"]:
        report()
    else:
        unittest.main()

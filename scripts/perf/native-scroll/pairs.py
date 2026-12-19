"""Reject partial traces before pairing. Nested times are inclusive in raw data."""
from collections import Counter, defaultdict
from copy import deepcopy
import json
import os
from pathlib import Path
import statistics
import sys
import unittest


def need(condition):
    if not condition:
        raise ValueError("inconsistent scroll records")


def exclusive(v):
    need(len(v) == 32 and all(type(n) is int and n >= 0 for n in v))
    need(v[0] == v[3] + v[21] + v[22] and v[3] == v[6] == v[12] and v[9] <= v[6])
    need(v[23] + v[24] == sum(v[25:29]) and v[18] <= v[23] + v[24] - v[25])
    need(v[15] or not any(v[18:21] + v[23:29]))
    need(v[3] or not any(v[29:]))
    for k in range(0, 21, 3):
        need(v[k] or not any(v[k + 1:k + 3]))
    out = {}
    for offset, unit in [(1, "wall"), (2, "cpu")]:
        layout, platform, inner, tab, line, batch, raster = v[offset:21:3]
        values = [layout - platform, platform - inner, inner - tab - line,
                  tab, line, batch - raster, raster]
        need(min(values) >= 0)
        out[unit] = values
    return out


def reconcile(data, frames, enabled):
    steps = data["steps"]
    need(data["enabled"] is enabled and data["overflow"] is False and len(steps) == 1000)
    need(data["clamp"] == [10000, 10001])
    samples, misses = frames
    actual = []
    for i, step in enumerate(steps):
        before, after = step["before"], step["after"]
        need(step["index"] == i and before[0] == i * 10 and after[0] == i * 10 + 10)
        need(0 <= before[0] < before[1] <= 10001 and after[0] < after[1] <= 10001)
        need(i == 0 or steps[i-1]["after"] == before)
        body, gutter = step["native"]
        costs = [exclusive(body), exclusive(gutter)]
        wall, cpu = step["phases_ns"], step["phase_cpu"]
        need(len(wall) == len(cpu) == 3 and min(wall + cpu) >= 0)
        need(body[0] == sum(step["text"]) and gutter[0] == sum(step["gutter"]))
        need(body[15] == gutter[15])
        for phases, offset in [(wall, 1), (cpu, 2)]:
            need(body[offset] + gutter[offset] <= phases[1])
            need(body[15+offset] + gutter[15+offset] <= phases[2])
        need(step["cpu"] >= sum(cpu))
        step["residual_cpu"] = step["cpu"] - sum(cpu)
        step["exclusive"] = costs
        if not enabled:
            need(not any(body + gutter + cpu + wall + step["jobs"] + step["gap_jobs"]))
            need(step["cpu"] == step["clock_reads"] == step["reused"] == 0)
            need(step["text"] == step["gutter"] == step["canvas"] == [0, 0])
            need(step["overlap"] == [[0, 0], [0, 0]])
        elapsed = step["elapsed_ns"]
        if elapsed is None:
            need(step["residual_ns"] is None)
            step["state"] = "miss"
        else:
            need(step["residual_ns"] >= 0 and elapsed == sum(wall) + step["residual_ns"])
            actual.append((elapsed // 1000) / 1000)
            step["state"] = "late" if actual[-1] > 1000 / 120 else "on_time"
            if enabled:
                need(min(step["canvas"]) > 0 and step["clock_reads"] >= 6)
                need(body[15] == after[1] - after[0])
                need(body[0] + step["reused"] == body[15])
    need(steps[-1]["after"] == data["clamp"] and samples == actual and misses == 1000 - len(actual))
    return steps


def compare(left, right, mode):
    groups = defaultdict(list)
    unmatched = defaultdict(list)
    for i, (a, b) in enumerate(zip(left, right, strict=True)):
        if "miss" in (a["state"], b["state"]):
            unmatched["miss"].append(i)
            continue
        if mode == "off":
            groups["off"].append(i)
            continue
        for key in ["canvas", "before", "after", "overlap", "jobs", "gap_jobs"]:
            if a[key] != b[key]:
                unmatched[key].append(i)
                break
        else:
            changed = any(pair[1] for pair in a["overlap"])
            accepted = a["jobs"][1] + a["gap_jobs"][1] > 0
            groups[f'{a["state"]}/{b["state"]}/delivery={accepted}/changed={changed}'].append(i)
    def metrics(s):
        return [s["elapsed_ns"], s["cpu"], s["residual_cpu"]] + [
            n for lane in s["exclusive"] for unit in ["wall", "cpu"] for n in lane[unit]]
    results = {}
    for key, ids in groups.items():
        differences = [[y - x for x, y in zip(metrics(left[i]), metrics(right[i]))] for i in ids]
        results[key] = {"indices": ids, "median_delta_ns": list(map(statistics.median, zip(*differences)))}
    return {"states": [Counter(s["state"] for s in side) for side in (left, right)],
            "groups": results, "unmatched": unmatched}


def analyze():
    root = Path("evidence")
    order = json.loads((root / "order.json").read_text())
    need(Counter(map(tuple, order)) == Counter(
        (candidate, pair.replace("B", candidate), mode)
        for candidate in "BC" for pair in ["AA", "AB", "BA", "BB"] for mode in ["on", "off"]))
    failures = []
    for i, (candidate, pair, mode) in enumerate(order):
        sides = []
        for slot in range(2):
            tag = f"{i}-{slot}"
            try:
                trace = Path(os.environ["RUNNER_TEMP"]) / f"{tag}.json"
                need(trace.stat().st_size <= 4_000_000)
                data = json.loads(trace.read_text())
                frames = json.loads((root / f"{tag}.frames").read_text())
                steps = reconcile(data, frames, mode == "on")
                (root / f"{tag}.json").write_text(json.dumps(data))
                sides.append(steps)
            except (OSError, ValueError, TypeError, KeyError, IndexError):
                failures.append(tag)
        if len(sides) == 2:
            if pair[0] == candidate and pair[1] == "A":
                sides.reverse()
            (root / f"{i}.comparison").write_text(json.dumps(compare(*sides, mode)))
    if failures:
        raise ValueError(f"unreconciled slots {failures}")


class Controls(unittest.TestCase):
    def test_native_row_costs(self):
        v = json.loads(Path(os.environ["NESTED_SAMPLE"]).read_text())
        self.assertEqual(exclusive(v), {"wall": [10000, 10000, 15000, 5000, 40000, 10000, 10000],
                                        "cpu": [10, 10, 6, 4, 30, 10, 5]})
        for index, value in [(1, -1), (3, 2), (10, 25000), (20, 16), (15, 0), (26, 4)]:
            bad = v.copy()
            bad[index] = value
            self.assertRaises(ValueError, exclusive, bad)

    def test_native_scroll_pairs(self):
        span = lambda i: [10*i, min(10*i + 30, 10001)]
        steps = [dict(index=i, before=span(i), after=span(i+1), native=[[0]*32, [0]*32],
                      canvas=[0, 0], overlap=[[0, 0], [0, 0]],
                      phases_ns=[0]*3, phase_cpu=[0]*3, gap_jobs=[0]*2, jobs=[0]*2,
                      text=[0]*2, gutter=[0]*2, cpu=0, clock_reads=0, reused=0,
                      elapsed_ns=1000, residual_ns=1000) for i in range(1000)]
        d = dict(enabled=False, overflow=False, steps=steps, clamp=span(1000))
        frames = [[0.001]*1000, 0]
        reconcile(d, frames, False)
        for change in (lambda s: s.pop(), lambda s: s[2].update(index=1),
                       lambda s: s[2].update(canvas=[800, 550]),
                       lambda s: s[2]["overlap"][1].__setitem__(1, 1),
                       lambda s: s[2].update(cpu=-1), lambda s: s[2].update(clock_reads=2),
                       lambda s: s[3]["native"][0].__setitem__(21, 1)):
            bad = deepcopy(d)
            change(bad["steps"])
            self.assertRaises(ValueError, reconcile, bad, frames, False)
        steps[0].update(elapsed_ns=None, residual_ns=None)
        reconcile(d, [frames[0][1:], 1], False)
        self.assertEqual(compare(steps, steps, "off")["unmatched"]["miss"], [0])

    def test_native_scroll_pairs_traced(self):
        def traced(right):
            steps, samples = [], []
            before = [0, 30]
            for i in range(1000):
                top = 10 * (i + 1)
                rows = min(31 if right and i == 3 else 30, 10001 - top)
                lane = [0] * 32
                lane[0] = lane[15] = lane[21] = rows
                ns = 9_000_000 if i == int(right) else 7_000_000
                if right and i == 8:
                    ns = None
                else:
                    samples.append(ns // 1000 / 1000)
                changed = int(i == 1 or (right and i == 5))
                steps.append(dict(index=i, before=before, after=[top, top + rows],
                                  canvas=[801 if right and i == 2 else 800, 550],
                                  overlap=[[0, 0], [min(20, rows)-changed, changed]],
                                  jobs=[0, int(i == 1 or (right and i == 6))],
                                  gap_jobs=[int(right and i == 7), int(i == 9)],
                                  native=[lane, lane], text=[rows, 0], gutter=[rows, 0],
                                  clock_reads=6, reused=0, phases_ns=[0]*3, phase_cpu=[0]*3,
                                  cpu=10 + int(right), elapsed_ns=ns, residual_ns=ns))
                before = steps[-1]["after"]
            return reconcile(dict(enabled=True, overflow=False, steps=steps, clamp=before),
                             [samples, int(right)], True)

        report = compare(traced(False), traced(True), "on")
        self.assertEqual(report["unmatched"], {"canvas": [2], "after": [3], "before": [4],
                                               "overlap": [5], "jobs": [6], "gap_jobs": [7],
                                               "miss": [8]})
        def group(ids, delta):
            return dict(indices=ids, median_delta_ns=[delta, 1, 1] + [0]*28)
        self.assertEqual(report["groups"], {
            "late/on_time/delivery=False/changed=False": group([0], -2_000_000),
            "on_time/late/delivery=True/changed=True": group([1], 2_000_000),
            "on_time/on_time/delivery=True/changed=False": group([9], 0),
            "on_time/on_time/delivery=False/changed=False": group(list(range(10, 1000)), 0),
        })


if __name__ == "__main__":
    if sys.argv[1:] == ["report"]:
        analyze()
    else:
        unittest.main()

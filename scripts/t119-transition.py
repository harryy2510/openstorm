"""Exploratory paired timing comparison. Does not read or change gate results."""
import json
from pathlib import Path
from statistics import median

root = Path("evidence")
read = lambda name: json.loads((root / name).read_text())
columns = ["elapsed_ns", "rows_cpu_ns", "paint_cpu_ns", "fixed_cpu_ns",
           "misses", "bytes", "runs", "glyphs", "primitives", "reused"]
report = {
    "columns": columns,
    "method": "Medians in slot order and median stepwise second minus first. "
              "Match index, canvas, before/after ranges, gap and in-step jobs, gap layouts. "
              "Separate no-job/no-gap-layout subset. Exclude last four EOF steps. "
              "Strongest adjacent 100-step median elapsed change every 25 steps, "
              "requiring >=80 paints on each side and >=25% ratio (larger/smaller >=1.25). "
              "Selection on elapsed is descriptive. Also show fixed boundary 700. "
              "Each fixed workload follows timing and can affect later frames. "
              "Software counts omit work and cannot establish equal instruction counts. "
              "Thread cycles and instructions unavailable. No GPU timing.",
    "pairs": [],
}


def transition(steps):
    candidates = []
    for cut in range(100, 897, 25):
        windows = [[s["elapsed_ns"] for s in steps[start:start+100]
                    if s["elapsed_ns"] is not None] for start in [cut-100, cut]]
        if min(map(len, windows)) < 80:
            continue
        a, b = map(median, windows)
        if min(a, b) > 0 and max(a, b) / min(a, b) >= 1.25:
            scatter = sum(abs(v-m) for w, m in zip(windows, [a, b]) for v in w)
            candidates.append((max(a, b) / min(a, b), -scatter, cut, a, b))
    if candidates:
        ratio, _, cut, a, b = max(candidates)
        return ratio, cut, a, b
    return None


def vector(s):
    return [s["elapsed_ns"], *s["cpu_ns"][1:], s["witness_ns_checksum"][0],
            *s["native"][1][:4], s["native"][2][4], s["reused"]]


def summarize(pairs):
    if not pairs:
        return {"n": 0}
    left, right = zip(*pairs)
    a, b = list(map(vector, left)), list(map(vector, right))
    delta = [[v-u for u, v in zip(x, y)] for x, y in zip(a, b)]
    return {"n": len(pairs), "indices": [s["index"] for s in left],
            "medians": [list(map(median, zip(*rows))) for rows in [a, b, delta]],
            "late": [sum(s["elapsed_ns"] // 1000 > 1_000_000/120 for s in side)
                     for side in [left, right]]}


def matched(x, y):
    return (x["elapsed_ns"] is not None and y["elapsed_ns"] is not None
            and all(x[k] == y[k] for k in
                    ["index", "before", "after", "canvas", "jobs", "gap_jobs", "gap_layouts"]))


def compare(slots, start, end):
    both = [(x, y) for x, y in zip(*(s[start:end] for s in slots)) if matched(x, y)]
    quiet = [(x, y) for x, y in both if not any(x["jobs"] + x["gap_jobs"] + [x["gap_layouts"]])]
    similar = [(x, y) for x, y in quiet if min(x["witness_ns_checksum"][0],
                                                y["witness_ns_checksum"][0]) > 0
               and 1/1.10 <= x["witness_ns_checksum"][0]/y["witness_ns_checksum"][0] <= 1.10]
    return {"range": [start, end], "matched": summarize(both), "quiet": summarize(quiet),
            "quiet_fixed_cpu_within_factor_1.10": summarize(similar)}


def test_transition_and_matching():
    assert transition([{"elapsed_ns": 10}] * 1000) is None
    assert transition([{"elapsed_ns": 10}] * 700 + [{"elapsed_ns": 5}] * 300)[1] == 700
    a = dict(index=2, before=[20,58], after=[30,68], canvas=[1024,579],
             jobs=[0,0], gap_jobs=[0,0], gap_layouts=0, elapsed_ns=10)
    assert matched(a, a)
    for k, v in [("index", 3), ("canvas", [1024,576]), ("gap_jobs", [0,1]),
                 ("jobs", [1,0]), ("elapsed_ns", None)]:
        assert not matched(a, {**a, k:v})


test_transition_and_matching()
checksums = set()
for i, (mode, sides) in enumerate(read("order.json")):
    tags = [f"{i:02}-{j}-{side}-{mode}" for j, side in enumerate(sides)]
    item = {"tags": tags}
    report["pairs"].append(item)
    if mode == "ordinary":
        item["elapsed_only"] = []
        for tag in tags:
            data = read(tag + ".d14.json")
            item["elapsed_only"].append(None if data["missed"] else
                transition([{"elapsed_ns": round(ms*1e6)} for ms in data["samples_ms"]]))
        continue
    slots = [read(tag + ".json")["steps"] for tag in tags]
    for slot in slots:
        painted = [s for s in slot if s["elapsed_ns"] is not None]
        assert any(s["native"][1][0] > 0 for s in painted), "no native row misses"
        assert any(s["native"][2][4] > 0 for s in painted), "no scene insertions"
        checksums.update(s["witness_ns_checksum"][1] for s in painted)
    changes = list(map(transition, slots))
    item["ratio_cut_left_ns_right_ns"] = changes
    item["blocks"] = [compare(slots, k, min(k+100, 996)) for k in range(0, 996, 100)]
    item["cuts"] = {cut: [compare(slots, cut-100, cut), compare(slots, cut, cut+100)]
                    for cut in sorted({700} | {c[1] for c in changes if c})}
assert len(checksums) == 1
(root / "transitions.json").write_text(json.dumps(report, indent=2))

# A gap rebuild is not part of D14. Only label complete, single measured
# rebuilds with a compatible viewport and exactly the expected overlap.
rows = []
for path in sorted(root.glob("*-trace.json")):
    steps = read(path.name)["steps"]
    for s in steps:
        same, changed, incompatible = s["same_changed_incompatible"][1]
        overlap = max(0, min(s["before"][1], s["after"][1]) - s["after"][0])
        label = "other"
        if (s["rebuilds"] == [0, 1] and s["evictions"] == [1, 0]
                and s["gap_jobs"][1] == 1 and not s["gap_layouts"] and not s["jobs"][1]
                and s["elapsed_ns"] is not None and overlap):
            assert same + changed + incompatible == s["text"][1] == overlap
            label = "incompatible" if incompatible else "changed" if changed else "identical"
        rows.append(dict(file=path.name, index=s["index"], group=label,
                         same=same, changed=changed, incompatible=incompatible,
                         delivery_cpu_ns=s["delivery_cpu_ns"], phase_cpu_ns=s["cpu_ns"],
                         elapsed_ns=s["elapsed_ns"]))
(root / "colors.json").write_text(json.dumps(rows))

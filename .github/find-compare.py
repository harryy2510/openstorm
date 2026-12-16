"""Reconcile raw callbacks after all four blocks, retaining every slot."""
import json
from pathlib import Path

root = Path("target/evidence")
workload = dict(visited=2501, searched=2501, skipped=0, bytes_read=114494, streams=0)


def records(lines, tag):
    return [
        {key: int(value) for key, value in (pair.split("=") for pair in line.split()[1:])}
        for line in lines if line.startswith(tag + " ")
    ]


def collect(order, arm):
    base = root / order
    expected = [f"{session} {tree}" for tree in order for session in ("search", "find_in_files")]
    if (base / "order.txt").read_text().splitlines() != expected:
        raise ValueError(f"{order}: unexpected picker or Find order")
    rows = []
    for i, tree in enumerate(order):
        group, r = ("first", 0) if i == 0 else ("outer", i - 1)
        work = base / group
        hits = json.loads((work / "report.json").read_text())["samples"]["find_in_files_first_ms"]
        lines = (work / "pr" / f"find-in-files-{r}.log").read_text().splitlines()
        stage, = records(lines, "find_stages")
        worker, = records(lines, "find_worker")
        bins = records(lines, "find_io")
        where = f"{order} slot {i + 1}"
        if len(hits) != (1 if i == 0 else 3) or stage["first_hit_us"] / 1000 != hits[r]:
            raise ValueError(f"{where}: callback and report disagree")
        if any(stage[k] != v for k, v in workload.items()):
            raise ValueError(f"{where}: work changed")
        if len(bins) != (6 if arm == "probe" else 0):
            raise ValueError(f"{where}: unexpected split record count")
        row = dict(order=order, arm=arm, slot=i + 1, tree=tree, repeat=tree in order[:i],
                   group=group, round=r, **stage, **worker)
        for index, b in enumerate(bins):
            count = 500 if index < 5 else 1
            if b["bin"] != index + 1 or b["first_hit_us"] != stage["first_hit_us"]:
                raise ValueError(f"{where}: bin or callback mismatch")
            for op in ("open", "read"):
                ordinal = b[f"worst_{op}_ordinal"]
                worst = b[f"worst_{op}_ns"]
                if (b[op + "s"] != count or not 500 * index < ordinal <= 500 * index + count
                        or not 0 <= worst <= b[op + "_ns"] <= count * worst):
                    raise ValueError(f"{where}: invalid {op} bin {b}")
        if bins:
            for op in ("open", "read"):
                row[op + "_ns"] = sum(b[op + "_ns"] for b in bins)
                key = f"worst_{op}_ns"
                ordinal = f"worst_{op}_ordinal"
                peak = max(bins, key=lambda b: b[key])
                row.update({key: peak[key], ordinal: peak[ordinal]})
            if (row["open_ns"] + row["read_ns"]) // 1000 > stage["open_read_us"]:
                raise ValueError(f"{where}: split exceeds enclosing stage")
        print(json.dumps(row), flush=True)
        rows.append(dict(row, bins=bins))
    return rows


a = collect("AABB", "control")
e = collect("EEFF", "probe")
c = collect("CDCD", "probe")
g = collect("GHGH", "control")
(root / "observations.json").write_text(json.dumps(a + e + c + g, indent=2))
for control, probe in zip(a + g, e + c, strict=True):
    print(probe["order"], "minus", control["order"], "slot", probe["slot"],
          {k: probe[k] - control[k] for k in ("first_hit_us", "open_read_us", "thread_cpu_us")})

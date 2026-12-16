"""Reconcile callbacks, branch identity, logical work and actual reads."""
import json
from pathlib import Path

root = Path("target/evidence")
workload = dict(visited=2501, searched=2501, skipped=0, bytes_read=114494, streams=0)


def record(lines, tag):
    line, = [line for line in lines if line.startswith(tag + " ")]
    return {key: int(value) for key, value in (pair.split("=") for pair in line.split()[1:])}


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
        stage = record(lines, "find_stages")
        worker = record(lines, "find_worker")
        ordered = record(lines, "find_ordered")
        callback = record(lines, "find_callback")
        final = record(lines, "find_final")
        identity, = [line for line in lines if line.startswith("find_identity ")]
        where = f"{order} slot {i + 1}"
        if len(hits) != (1 if i == 0 else 3) or stage["first_hit_us"] / 1000 != hits[r]:
            raise ValueError(f"{where}: callback and report disagree")
        if any(stage[k] != v for k, v in workload.items()):
            raise ValueError(f"{where}: logical work changed")
        if ordered["parallel"] != int(arm == "probe") or ordered["hits"] != 1:
            raise ValueError(f"{where}: wrong arm or hit count")
        if ('"packages/pkg10/src/feature0/Component10250.tsx"' not in identity
                or "NeedleToken" not in identity or "line: 1, column: 14" not in identity):
            raise ValueError(f"{where}: unexpected first match {identity}")
        if not stage["first_hit_us"] <= ordered["returned_us"] <= worker["elapsed_us"]:
            raise ValueError(f"{where}: callback outside worker interval")
        limit = 4 if arm == "probe" else 0
        for counts in (callback, final):
            if not (2501 <= counts["completed"] <= counts["reads"] <= counts["opens"]
                    <= counts["metadata"] <= 2501 + limit
                    and 114494 <= counts["bytes"] <= 114494 + 8193 * (counts["completed"] - 2501)):
                raise ValueError(f"{where}: physical work outside window {counts}")
        if final["reads"] != final["completed"] or any(final[k] < v for k, v in callback.items()):
            raise ValueError(f"{where}: incomplete accounting")
        row = dict(order=order, arm=arm, slot=i + 1, tree=tree, repeat=tree in order[:i],
                   group=group, round=r, **stage, **worker, **ordered,
                   identity=identity, callback=callback, final=final,
                   drain_us=ordered["returned_us"] - stage["first_hit_us"],
                   extra_metadata=final["metadata"] - 2501, extra_opens=final["opens"] - 2501,
                   extra_reads=final["reads"] - 2501, extra_bytes=final["bytes"] - 114494)
        print(json.dumps(row), flush=True)
        rows.append(row)
    return rows


a = collect("AABB", "control")
e = collect("EEFF", "probe")
c = collect("CDCD", "probe")
g = collect("GHGH", "control")
rows = a + e + c + g
if len({(row["order_hash"], row["identity"]) for row in rows}) != 1:
    raise ValueError("Different path order or first match")
(root / "observations.json").write_text(json.dumps(rows, indent=2))
for control, probe in zip(a + g, e + c, strict=True):
    print(probe["order"], "minus", control["order"], "slot", probe["slot"],
          {k: probe[k] - control[k] for k in (
              "first_hit_us", "returned_us", "drain_us", "elapsed_us", "process_cpu_us",
              "extra_metadata", "extra_opens", "extra_reads", "extra_bytes")})

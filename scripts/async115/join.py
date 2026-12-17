"""One session per process. Nanoseconds, half-open wall intervals, no CPU prorating."""
from collections import defaultdict
from pathlib import Path
from statistics import median
import json
import sys

ROOT = Path("evidence")
ORDER = ["enqueue", "worker", "completed", "deliver", "accept", "returned"]
# Each edge holds [kind, job ID or zero, monotonic ns, thread CPU ns, fields].
# request fields: visible lines, current covered bytes, running, disabled.
# enqueue fields: query bytes, edit count, full flag, version, has tree.
# accept and moved carry a boolean as field zero. No thread CPU subtraction
# across lanes: only worker -> completed and foreground -> foreground.


def jobs_for(rows):
    by_id = defaultdict(list)
    request = None
    for edge in rows:
        kind, job, wall, cpu, fields = edge
        if kind == "request":
            request = fields
        if job:
            by_id[job].append(edge)
            if kind == "enqueue":
                assert request is not None and not any(request[4:])
                edge.append(request)
    jobs = []
    for job, events in by_id.items():
        assert [x[0] for x in events] == ORDER[:len(events)]
        assert all(x[2] <= y[2] for x, y in zip(events, events[1:]))
        values = {x[0]: x[2] for x in events}
        record = dict(id=job, edges=values, request=events[0][5], query=events[0][4],
                      censored=len(events) < len(ORDER))
        for i, j, key, column in [(0, 1, "queue", 2), (1, 2, "worker_cpu", 3),
                                  (1, 2, "worker_wall", 2), (2, 3, "delivery_lag", 2),
                                  (3, 5, "ui_cpu", 3), (3, 5, "ui_wall", 2)]:
            if len(events) > j:
                record[key] = events[j][column] - events[i][column]
                assert record[key] >= 0
        if len(events) >= 5:
            record["accepted"] = bool(events[4][4][0])
        jobs.append(record)
    return jobs


def interval(left, right, jobs, rows):
    lo, hi = left[2], right[2]
    assert lo <= hi and left[3] <= right[3]
    item = dict(bounds=[lo, hi], ui_cpu=right[3]-left[3], spans=[],
                requests=[x[4] for x in rows if x[0] == "request" and lo <= x[2] < hi])
    for job in jobs:
        times = job["edges"]
        if times["enqueue"] >= hi or times.get("returned", hi) <= lo:
            continue
        for start, end in [("enqueue", "worker"), ("worker", "completed"),
                           ("completed", "deliver"), ("deliver", "returned")]:
            if start in times:
                a, b = max(lo, times[start]), min(hi, times.get(end, hi))
                if b > a:
                    item["spans"].append([job["id"], start, a, b, end not in times])
    return item


def join(data):
    rows = data.pop("edges")
    cut = rows[-1]
    assert cut[0] == "cut" and all(x[2] <= cut[2] for x in rows)
    jobs = jobs_for(rows)
    assert jobs and any("ui_cpu" in job for job in jobs)
    ui = [x for x in rows if x[0] not in ("worker", "completed")]
    assert all(x[2] <= y[2] and x[3] <= y[3] for x, y in zip(ui, ui[1:]))
    bounds = [x for x in ui if x[0] in ("dispatch", "moved", "painted", "missed")]
    assert len(bounds) == 3002 and bounds[-1][0] == "moved" and not bounds[-1][4][0]
    prev = ui[0]
    requests = [x for x in ui if x[0] == "request"]
    for i, step in enumerate(data["steps"]):
        start, moved, end = bounds[i*3:i*3+3]
        assert start[0] == "dispatch" and moved[0] == "moved" and moved[4][0]
        if step["elapsed_ns"] is None:
            assert end[0] == "missed"
        else:
            assert end[0] == "painted" and end[2]-start[2] == step["elapsed_ns"]
        step["prior_gap" if i else "initial"] = interval(prev, start, jobs, requests)
        step["to_move"] = interval(start, moved, jobs, requests)
        step["to_end"] = interval(moved, end, jobs, requests)
        prev = end
    data.update(jobs_trace=jobs, tail=interval(prev, cut, jobs, requests), cutoff=cut[2])
    return data


def compare(pair):
    left, right = pair
    common = [(x, y) for x, y in zip(left["steps"], right["steps"])
              if all(x[k] == y[k] for k in ["index", "before", "after", "text", "gutter"])
              and None not in [x["elapsed_ns"], y["elapsed_ns"]]]
    # Match the nth occurrence of identical work. Different launch counts
    # remain visible in the raw rows and unmatched totals.
    def keyed(data):
        result = {}
        counts = defaultdict(int)
        for job in data["jobs_trace"]:
            if not job["censored"]:
                key = tuple(job["request"] + job["query"])
                result[key, counts[key]] = job
                counts[key] += 1
        return result
    a, b = map(keyed, pair)
    keys = sorted(a.keys() & b.keys())
    fields = ["queue", "worker_wall", "worker_cpu", "delivery_lag", "ui_cpu"]
    return dict(matched_steps=len(common), job_counts=[len(d["jobs_trace"]) for d in pair],
                matched_job_ids=[[a[k]["id"], b[k]["id"]] for k in keys],
                unmatched_complete=[len(a)-len(keys), len(b)-len(keys)],
                median_second_minus_first={f: median(b[k][f]-a[k][f] for k in keys)
                                           for f in fields} if keys else None,
                matched_late=[sum(s[i]["elapsed_ns"] // 1000 > 1e6/120 for s in common)
                              for i in [0, 1]])


def test():
    pre = ["request", 0, 1, 1, [0, 36, 0, 0, 0, 0]]
    events = [[k, 1, 10*i+2, c, [1]*6] for i, (k, c) in
              enumerate(zip(ORDER, [4, 100, 103, 6, 8, 11]))]
    job, = jobs_for([pre] + [e[:] for e in events])
    assert job["worker_cpu"] == 3 and job["ui_cpu"] == 5 and job["delivery_lag"] == 10
    assert interval(["", 0, 17, 4], ["", 0, 32, 6], [job], [])["spans"] == [
        [1, "worker", 17, 22, False], [1, "completed", 22, 32, False]]
    partial, = jobs_for([pre] + [e[:] for e in events[:2]])
    assert partial["censored"] and "worker_cpu" not in partial
    assert interval(["", 0, 12, 4], ["", 0, 25, 4], [partial], [])["spans"] == [
        [1, "worker", 12, 25, True]]
    try:
        jobs_for([pre, events[0][:], events[2][:]])
    except AssertionError:
        return
    raise AssertionError("missing worker start accepted")


if __name__ == "__main__":
    if sys.argv[1:] == ["--test"]:
        test()
        sys.exit()
    summary = []
    for i, sides in enumerate(json.loads((ROOT / "order.json").read_text())):
        pair = []
        for j, side in enumerate(sides):
            tag = f"{i}-{j}-{side}"
            data = join(json.loads((ROOT / f"{tag}.json").read_text()))
            (ROOT / f"{tag}.joined.json").write_text(json.dumps(data))
            pair.append(data)
        summary.append({"order": sides, **compare(pair)})
    (ROOT / "pairs.json").write_text(json.dumps(summary, indent=2))

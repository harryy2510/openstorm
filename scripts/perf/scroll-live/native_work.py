"""Validate the separate native record before handing identities to T141."""
from collections import Counter
from pathlib import Path
import sys

from timeline import digest, need, timeline, unsigned

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent / "scroll-syntax"))
from report import phases
from pairs import exclusive


def work(record, rows, borrowed, traced):
    keys = []
    unsigned(rows, borrowed)
    need(borrowed <= rows)
    for v, d, ink in zip(record["native"], record["details"], record["submissions"], strict=True):
        unsigned(*v, *d, ink)
        exclusive(v)
        phases(v, d)
        if not traced:
            need(not any(v + d + [ink]))
        else:
            need(v[0] + borrowed == v[15] == rows and not v[28])
            need(bool(v[23] + v[24]) == bool(ink))
            # T131 intentionally varies cache hits and requests. Keep the
            # misses, attributed input, resolved output and paint order.
            keys.append([v[3], v[9], v[18], *v[23:], *d[12:], ink])
    need(len(record["native"]) == 2)
    return keys


def decode(binding, trace, samples_us, missed, replay=None):
    traced = binding.mode == "on"
    need(trace["enabled"] is traced and trace["overflow"] is False)
    need(trace["clamp"] == [10000, 10001] and len(trace["steps"]) == 1000)
    rows = trace["journal"]
    data = timeline(binding, rows, count=trace["count"], lost=0,
                    samples_us=samples_us, missed=missed, replay=replay)
    boundaries, paints, budgets = Counter(), {}, {}
    for _, t, _, i, _, kind, cpu, args in rows:
        if kind == "dispatch":
            start = (t, cpu)
        elif kind == "enter":
            boundaries[i, args[0]] += 1
        elif kind == "painted" and i <= 1000:
            paints[i] = args[4]
            if traced:
                budgets[i] = (t-start[0], cpu-start[1])
    ids = list(data["identities"])
    for i, record in enumerate(trace["steps"], 1):
        after = [10*i, min(10*i + 36, 10001)]
        need(record["index"] == i-1 and record["after"] == after)
        need(record["before"] == [10*i-10, min(10*i+26, 10001)])
        need(record["elapsed_ns"] == data["frames"][i-1])
        for name, pos in (("native", 3), ("raster", 18)):
            need(boundaries[i, name] == sum(lane[pos] for lane in record["native"]))
        if i not in paints:
            need(record["geometry"] is None and i not in data["costs"])
            # Preparation may have run before the miss. Never transfer its
            # counts to a later step or infer a duration for the missing paint.
            for v, d, ink in zip(record["native"], record["details"], record["submissions"], strict=True):
                exclusive(v)
                phases(v, d)
                need(not v[15] and not ink and (traced or not any(v+d)))
            continue
        need(record["geometry"] == [list(binding.canvas), after])
        n = after[1]-after[0]
        need(paints[i] <= min(n, 26))
        key = work(record, n, paints[i], traced)
        if traced:
            costs = data["costs"][i]
            for offset, unit in enumerate(("wall", "cpu"), 1):
                need(sum(v for k, v in costs.items() if k.startswith(unit+"_")) == budgets[i][offset-1])
                for name, pos in (("native", 3), ("raster", 18)):
                    need(sum(l[pos+offset] for l in record["native"]) <= costs[unit+"_"+name])
                # The T126 paint batch includes raster. Do not charge it again.
                need(sum(l[15+offset] for l in record["native"]) <=
                     costs[unit+"_paint"] + costs[unit+"_raster"])
                need(sum(l[offset] for l in record["native"]) <=
                     costs[unit+"_preparation"] + costs[unit+"_native"])
            ids[i-1] = digest([ids[i-1], key])
    return dict(data, identities=ids)

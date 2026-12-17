"""Balanced descriptive contrasts in ns. No causal, wait or A/B attribution."""
import json
from pathlib import Path
from statistics import mean, median

out = Path("evidence")
paths = (out / "paths.txt").read_text().splitlines()
plan = [tuple(map(int, row.split())) for row in (out / "plan.txt").read_text().splitlines()]
assert len(plan) == 76 and plan == plan[::-1]
assert set(plan[:38]) == {(k, mode) for k in range(19) for mode in (0, 1)}
fields = "tid open_ns outer_ns user_ns system_ns blank_ns blank_outer_ns blank_user_ns blank_system_ns".split()
header = "slot shift cpu_on first_hit_ns open_ns read_ns eof_ns bytes visits opens reads eof_checks".split()
(out / "columns.json").write_text(json.dumps(dict(slot=header + ["hit_path"], row=fields)))
cells, slots, tids = [], [], set()
with (out / "raw.txt").open() as raw:
    for slot, (k, mode) in enumerate(plan):
        tag, *nums, hit = next(raw).split()
        assert tag == "slot" and hit == paths[-1] and len(nums) == len(header)
        sample = dict(zip(header, map(int, nums)))
        assert [sample[key] for key in header[:3]] == [slot, k, mode]
        assert [sample[key] for key in header[-5:]] == [114494, 2501, 2501, 2501, 2501]
        slots.append(sample)
        order = paths[k*128:2432] + paths[:k*128] + paths[2432:]
        visits = []
        for path in order:
            actual, values = next(raw).split(" ", 1)
            assert actual == path
            v = json.loads(values)
            assert len(v) == len(fields) and all(type(x) is int and x >= 0 for x in v)
            if mode:
                assert v[0] and v[2] >= v[1] and v[6] >= v[5]
                tids.add(v[0])
            else:
                assert v[0] == 0 and not any(v[2:])
            visits.append(v)
        assert sum(v[1] for v in visits) == sample["open_ns"]
        for pos in range(19):
            block = visits[pos*128:(pos+1)*128]
            costs = {"open_ns": [v[1] for v in block]}
            if mode:
                costs.update({fields[i]: [v[i] for v in block] for i in range(2, 9)})
                costs["cpu_ns"] = [v[3] + v[4] for v in block]
                costs["blank_cpu_ns"] = [v[7] + v[8] for v in block]
            cells.append(dict(slot=slot, sweep=slot//38, cpu_on=mode, shift=k,
                              path_block=(pos+k)%19+1, ordinal_block=pos+1,
                              mean_ns={key: mean(x) for key, x in costs.items()},
                              median_ns={key: median(x) for key, x in costs.items()}))
    assert next(raw, None) is None and len(tids) == 1

# Every marginal has one observation from each slot, including the ordered
# diagonal, and one from each opposing block. Report both sweeps separately.
contrasts = []
for sweep in (0, 1):
    for mode in (0, 1):
        group = [c for c in cells if c["sweep"] == sweep and c["cpu_on"] == mode]
        assert len(group) == len({(c["path_block"], c["ordinal_block"]) for c in group}) == 361
        for axis in ("path_block", "ordinal_block"):
            for target in (2, 5, 6):
                selected = [c for c in group if c[axis] == target]
                others = [c for c in group if c[axis] not in (2, 5, 6)]
                assert len(selected) == 19 and len(others) == 19 * 16
                for stat in ("mean_ns", "median_ns"):
                    for key in group[0][stat]:
                        baseline = mean(c[stat][key] for c in others)
                        observed = mean(c[stat][key] for c in selected)
                        contrasts.append(dict(sweep=sweep, cpu_on=mode, axis=axis, block=target,
                                              cell_stat=stat, metric=key, target_ns=observed,
                                              other_16_ns=baseline, difference_ns=observed-baseline))

observer = []
for i in range(0, 76, 2):
    off, on = sorted(slots[i:i+2], key=lambda s: s["cpu_on"])
    assert off["shift"] == on["shift"] and off["cpu_on"] == 0 and on["cpu_on"] == 1
    observer.append(dict(off=off["slot"], on=on["slot"], shift=on["shift"],
                         open_on_minus_off_ns=on["open_ns"]-off["open_ns"],
                         hit_on_minus_off_ns=on["first_hit_ns"]-off["first_hit_ns"]))
for name, data in dict(cells=cells, slots=slots, contrasts=contrasts, observer=observer).items():
    (out / f"{name}.json").write_text(json.dumps(data, indent=2))

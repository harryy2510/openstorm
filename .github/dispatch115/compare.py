"""Within-slot adjacent contrasts, before any between-slot comparison."""
import json
from pathlib import Path
from statistics import median

out = Path("evidence")
paths = (out / "paths.txt").read_text().splitlines()
assert len(paths) == len(set(paths)) == 2501
plan = [6, 0, 1, 2, 6, 3, 4, 5]
plan += plan[::-1]
header = "slot shift enabled hit_ns open_ns read_ns eof_ns bytes visits opens reads eof_checks".split()
keys = ["target", "stable", "null"]
fields = ["tid"] + [f"{k}_{m}_ns" for k in keys for m in ("inner", "outer", "user", "system")] + ["order"]
orders = ["TSN", "TNS", "STN", "SNT", "NTS", "NST"]
slots, blocks, tids = [], [], set()
with (out / "raw.txt").open() as raw:
    tag, stable = next(raw).split()
    assert tag == "stable" and stable not in paths
    for slot, shift in enumerate(plan):
        tag, *nums, hit = next(raw).split()
        assert tag == "slot" and hit == paths[-1] and len(nums) == len(header)
        sample = dict(zip(header, map(int, nums)))
        assert [sample[key] for key in header[:3]] == [slot, shift, int(shift != 6)]
        assert [sample[key] for key in header[-5:]] == [114494, 2501, 2501, 2501, 2501]
        slots.append(sample)
        if shift == 6:
            continue
        rows = []
        for i, path in enumerate(paths):
            actual, values = next(raw).split(" ", 1)
            assert actual == path
            v = json.loads(values)
            assert len(v) == len(fields) and all(type(x) is int and x >= 0 for x in v)
            assert v[0] and v[-1] == (i+shift) % 6 and all(v[k+1] >= v[k] for k in (1,5,9))
            tids.add(v[0])
            rows.append(v)
        assert sum(v[1] for v in rows) == sample["open_ns"]
        for pos in range(0, 2501, 128):
            cells = rows[pos:pos+128]
            metrics = {name: median(r[j] for r in cells) for j, name in enumerate(fields[1:-1], 1)}
            for j in (5,9):
                for m in (0,3):
                    metrics[f"target_minus_{fields[j+m]}"] = median(r[1+m]-r[j+m] for r in cells)
            blocks.append(dict(slot=slot, block=pos//128+1, visits=len(cells), medians=metrics))
    assert next(raw, None) is None and len(tids) == 1
for key, data in dict(columns=dict(stable=stable, row=fields, header=header+["hit"], orders=orders),
                      slots=slots, blocks=blocks).items():
    (out / f"{key}.json").write_text(json.dumps(data, indent=2))

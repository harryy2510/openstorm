"""Paired worker opens only. Durations include observer costs, never infer wait."""
from hashlib import sha256
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import unittest

PINS = {key: sha for key, sha, _ in (line.split() for line in
        Path(__file__).with_name("pins.txt").read_text().splitlines())}
# PathBuf compares components. File IDs are the generator's numeric suffixes.
IDS = sorted(range(50_000), key=lambda i: (f"pkg{i%40}", f"feature{i%250}",
                                          f"Component{i}.tsx"))[:2501]
ORDERS = ("AB", "AA", "BB", "BA")
PLAN = [(mode, order, pos, side)
        for mode, sequence in (("on", ORDERS), ("off", ORDERS[::-1]))
        for order in sequence for pos, side in enumerate(order)]
OUT = Path("evidence")
COLUMNS = ("visit id open_errno elapsed_ns user_start_ns system_start_ns cpu_start_error "
           "user_end_ns system_end_ns cpu_end_error t113_outer_ns").split()


def save(name, value):
    (OUT / name).write_text(json.dumps(value, allow_nan=False))


def records(row):
    enabled = row["mode"] == "on"
    legacy = row["role"] == "historic-A"
    stage, summary, clock = row["find_stages"], row["paired_summary"], row["paired_clock"]
    assert clock["overflow"] == 0
    assert row["paired_ids"] == IDS and IDS[-1] == clock["first"] == 10250
    assert clock["hits"] == summary["results"] == summary["cancelled"] == 1
    assert summary["truncated"] == 0
    assert clock["resolution_ns"] > 0 and clock["cpu_quantum_ns"] == 1000
    assert clock["pid"] > 0 and (clock["tid"] > 0) == enabled
    assert stage["visited"] == stage["searched"] == 2501
    assert stage["skipped"] == stage["streams"] == stage["mixed_stream_us"] == 0
    assert stage["bytes_read"] == 114494
    assert row["hit_ms"] == stage["first_hit_us"] / 1000 > 0
    assert stage["open_read_us"] == summary["open_read_ns"] // 1000
    for field in ("elapsed_us", "thread_cpu_us", "process_cpu_us", "index_jobs",
                  "index_overlap_us", "git_jobs", "git_overlap_us"):
        assert row["find_worker"][field] >= 0
    if legacy:
        assert "paired_totals" not in row and "find_io" not in row
    else:
        io, totals = row["find_io"], row["paired_totals"]
        assert io["first_hit_us"] == stage["first_hit_us"]
        assert sum(totals.values()) == summary["open_read_ns"]
        for op in ("open", "initial_read", "eof_check"):
            assert io[op+"_count"] == 2501
            assert totals[op+"_ns"] // 1000 == io[op+"_total_us"]
    rows = row["paired_rows"]
    if not enabled:
        assert rows == []
        return
    assert len(rows) == 2501
    u = s = 0
    for visit, (file_id, r) in enumerate(zip(IDS, rows), 1):
        assert len(r) == len(COLUMNS) and all(type(x) is int for x in r)
        assert r[:3] == [visit, file_id, 0]
        assert r[6] == r[9] == 0 and r[3] >= 0
        assert u <= r[4] <= r[7] and s <= r[5] <= r[8]
        u, s = r[7:9]
        assert r[10] == -1 if legacy else r[10] >= r[3]
    if not legacy:
        outer = [r[10] for r in rows]
        assert sum(outer) == totals["open_ns"]
        assert max(outer) // 1000 == io["open_max_us"]
        assert outer.index(max(outer)) + 1 == io["open_first_max_visit"]


def orders(group, slots):
    assert len(slots) == len(PLAN)
    seen = set()
    for slot, (mode, order, position, side) in zip(slots, PLAN):
        role = group + "-" + side
        assert (slot["mode"], slot["order"], slot["position"]) == (mode, order, position)
        assert slot["role"] == role and slot["revision"] == PINS[role]
        assert slot["binary"] == slots["AB".index(side)]["binary"]
        assert slot["snapshot"] == slots[0]["snapshot"]
        pid = slot["paired_clock"]["pid"]
        assert pid not in seen
        seen.add(pid)
        records(slot)


def compare(group, slots, write=save):
    orders(group, slots)
    summary = [{k: v for k, v in slot.items() if k not in ("paired_rows", "paired_ids")}
               for slot in slots]
    write(group + "-controls.json", summary)
    pairs = {a["order"]: (a["paired_rows"], b["paired_rows"])
             for a, b in zip(slots[::2], slots[1::2]) if a["mode"] == "on"}
    report = []
    for i, file_id in enumerate(IDS):
        point = dict(visit=i+1, id=file_id)
        for name, value in (("elapsed", lambda r: r[3]), ("user", lambda r: r[7]-r[4]),
                            ("system", lambda r: r[8]-r[5])):
            delta = {key: value(b[i])-value(a[i]) for key, (a, b) in pairs.items()}
            spread = max(abs(delta["AA"]), abs(delta["BB"]))
            point[name+"_ns"] = dict(AB_B_minus_A=delta["AB"], BA_B_minus_A=-delta["BA"],
                                     AA=delta["AA"], BB=delta["BB"], spread=spread,
                                     recurring_B_excess=min(delta["AB"], -delta["BA"]) > spread,
                                     recurring_A_excess=max(delta["AB"], -delta["BA"]) < -spread)
        report.append(point)
    write(group + "-matched.json", report)


def read_log(path, slot):
    # Only numerical probe lines can leave the temporary runner.
    if not path.exists():
        return
    assert path.stat().st_size < 4_000_000
    for line in path.read_text().splitlines():
        key, _, data = line.partition(" ")
        if key in ("paired_rows", "paired_ids"):
            assert key not in slot and re.fullmatch(r"[0-9 ,\[\]-]+", data)
            value = json.loads(data)
            assert type(value) is list and len(value) <= 2501
            slot[key] = value
        elif key in ("find_worker", "find_io", "find_stages", "paired_summary",
                     "paired_clock", "paired_totals"):
            assert key not in slot and len(data) < 2048
            fields = {}
            for entry in data.split():
                name, number = entry.split("=")
                assert re.fullmatch("[a-z_]+", name) and name not in fields
                fields[name] = int(number)
            slot[key] = fields


def digest(path):
    with path.open("rb") as f:
        h = sha256()
        for block in iter(lambda: f.read(1024 * 1024), b""):
            h.update(block)
    return h.hexdigest()


def collect():
    tmp = Path(os.environ["RUNNER_TEMP"])
    cache = tmp / "paired-search"
    assert not cache.exists()
    save("order.json", dict(plan=PLAN, sources=PINS, columns=COLUMNS))
    harness = tmp / "storm-perf"
    assert digest(harness) == (OUT / "harness.sha256").read_text().split()[0]
    snapshot = None
    for group in ("historic", "matched"):
        slots = []
        for n, (mode, order, pos, side) in enumerate(PLAN):
            role = group + "-" + side
            app = tmp / role / "openstorm"
            tag = f"{group}-{n:02}"
            work = tmp / tag
            report = work / "report.json"
            slot = dict(role=role, revision=PINS[role], binary=digest(app), mode=mode,
                        order=order, position=pos, index=n)
            assert slot["binary"] == (OUT / (role+".sha256")).read_text().split()[0]
            try:
                result = subprocess.run([harness, "run", "--app", app, "--app-env",
                                         "PAIRED_OPENS="+mode, "--search-only", "--runs", "1",
                                         "--search-cache", cache, "--work", work, "--out", report],
                                        stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
                                        timeout=180)
                slot["exit"] = result.returncode
                result.check_returncode()
                slot["hit_ms"], = json.loads(report.read_text())["samples"]["find_in_files_first_ms"]
                project = cache / "search-fixture-v1"
                slot["snapshot"] = []
                for item in (project, project.with_suffix(".ready"),
                             project / "packages/pkg39/src/feature249/Component49999.tsx"):
                    stat = item.stat()
                    slot["snapshot"].append([stat.st_dev, stat.st_ino, stat.st_mtime_ns, stat.st_size])
                if snapshot is None:
                    snapshot = slot["snapshot"]
                assert slot["snapshot"] == snapshot
            finally:
                try:
                    read_log(work / "pr/find-in-files-0.log", slot)
                finally:
                    save(tag+".json", slot)
            records(slot)
            slots.append(slot)
        compare(group, slots)


def synthetic(index):
    mode, order, pos, side = PLAN[index]
    role = "matched-" + side
    raw = [[i, num, 0, 900, 0, 0, 0, 0, 0, 0, 1001]
           for i, num in enumerate(IDS, 1)] if mode == "on" else []
    io = dict(first_hit_us=20000, open_max_us=1, open_first_max_visit=1)
    totals = {}
    for key in ("open", "initial_read", "eof_check"):
        totals[key+"_ns"] = 2501 * 1001
        io[key+"_count"] = 2501
        io[key+"_total_us"] = totals[key+"_ns"] // 1000
    return dict(mode=mode, order=order, position=pos, role=role, revision=PINS[role],
                snapshot=[123], binary=side, hit_ms=20, paired_rows=raw, paired_ids=IDS.copy(),
                paired_clock=dict(first=10250, hits=1, overflow=0, resolution_ns=1, cpu_quantum_ns=1000,
                                  pid=index+1, tid=int(mode == "on")),
                paired_summary=dict(cancelled=1, truncated=0, results=1, open_read_ns=sum(totals.values())),
                find_stages=dict(first_hit_us=20000, visited=2501, searched=2501, skipped=0,
                                 streams=0, mixed_stream_us=0, bytes_read=114494,
                                 open_read_us=sum(totals.values())//1000),
                find_worker=dict(elapsed_us=21000, thread_cpu_us=20000, process_cpu_us=24000,
                                 index_jobs=0, git_jobs=0, index_overlap_us=0, git_overlap_us=0),
                paired_totals=totals, find_io=io)


class Paired(unittest.TestCase):
    def test_paired_open_records(self):
        slot = synthetic(0)
        records(slot)
        rows = slot["paired_rows"]
        for invalid in (rows[:-1], [rows[0], *rows[:-1]], rows[::-1]):
            with self.assertRaises(AssertionError):
                records(dict(slot, paired_rows=invalid))
        for column, bad in ((1, rows[1][1]), (2, 2), (3, -1), (6, -1), (10, 1000)):
            with self.assertRaises(AssertionError):
                first = rows[0].copy()
                first[column] = bad
                records(dict(slot, paired_rows=[first, *rows[1:]]))
        with self.assertRaises(AssertionError):
            records(dict(synthetic(8), paired_rows=rows))
        with self.assertRaises(AssertionError):
            records(dict(slot, paired_clock=dict(slot["paired_clock"], overflow=1)))
        slot["role"] = "historic-A"
        del slot["find_io"], slot["paired_totals"]
        for row in rows:
            row[10] = -1
        records(slot)

    def test_paired_open_orders(self):
        slots = [synthetic(i) for i in range(len(PLAN))]
        # Slot order AB, AA, BB, BA. CPU baselines vary independently.
        elapsed = [10, 18, 12, 10, 10, 13, 17, 10]
        user = [18, 10, 10, 15, 11, 10, 10, 16]
        system = [10, 15, 10, 11, 15, 10, 16, 10]
        for i, slot in enumerate(slots[:8]):
            rows = slot["paired_rows"]
            rows[0][3] = elapsed[i]
            rows[-1][3] = 18 if i in (1, 7) else 10
            last = rows[-1]
            last[4], last[5] = i * 1000, i * 2000
            last[7], last[8] = last[4] + user[i]*1000, last[5] + system[i]*1000
        out = {}
        compare("matched", slots, out.__setitem__)
        report = out["matched-matched.json"]
        self.assertEqual([(p["visit"], p["id"]) for p in report], list(enumerate(IDS, 1)))
        self.assertEqual(report[0]["elapsed_ns"], dict(
            AB_B_minus_A=8, BA_B_minus_A=7, AA=-2, BB=3, spread=3,
            recurring_B_excess=True, recurring_A_excess=False))
        self.assertEqual(report[-1]["user_ns"], dict(
            AB_B_minus_A=-8000, BA_B_minus_A=-6000, AA=5000, BB=-1000, spread=5000,
            recurring_B_excess=False, recurring_A_excess=True))
        # Equal to control spread in AB, above it in BA. No recurring excess.
        self.assertEqual(report[-1]["system_ns"], dict(
            AB_B_minus_A=5000, BA_B_minus_A=6000, AA=1000, BB=-5000, spread=5000,
            recurring_B_excess=False, recurring_A_excess=False))
        self.assertEqual(report[-1]["elapsed_ns"], dict(
            AB_B_minus_A=8, BA_B_minus_A=-8, AA=0, BB=0, spread=0,
            recurring_B_excess=False, recurring_A_excess=False))
        self.assertEqual([s["mode"] for s in out["matched-controls.json"]], ["on"]*8 + ["off"]*8)
        for invalid in (slots[:-1], slots[:8], slots[::-1], [slots[0], *slots[:-1]]):
            with self.assertRaises(AssertionError):
                orders("matched", invalid)
        for key, field, bad in (("paired_summary", "cancelled", 0), ("paired_clock", "first", 1),
                                ("find_stages", "bytes_read", 114493), ("find_stages", "searched", 2500),
                                ("find_stages", "skipped", 1), ("find_stages", "streams", 1),
                                ("paired_ids", 0, IDS[1])):
            broken = synthetic(15)
            broken[key][field] = bad
            with self.assertRaises(AssertionError):
                orders("matched", [*slots[:-1], broken])


if __name__ == "__main__":
    if sys.argv[1] == "test":
        unittest.main(argv=[sys.argv[0]], verbosity=2)
    elif sys.argv[1] == "collect":
        collect()
    else:
        raise SystemExit("use test or collect")

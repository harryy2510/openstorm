from pathlib import Path
import sys
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
from pairs import GUARD, PLAN, IDS, OPS, SOURCE, body, guard, metrics, opens, report


def synthetic(i):
    block, mode, group, order, pos, side = PLAN[i]
    slot = opens.synthetic(0 if mode == "on" else 8)
    slot.update(block=block, mode=mode, group=group, order=order, position=pos, index=i,
                side=side, revision=SOURCE[side], binary=side, exit=0, snapshot=123,
                paired_launch=dict(ticket=i, side=ord(side)), paired_return=dict(callback_ns=0))
    slot["paired_clock"]["pid"] = i + 1
    if side == "H":
        del slot["paired_totals"], slot["find_io"]
    else:
        for op in OPS:
            slot["find_io"][op+"_max_us"] = 1
            slot["find_io"][op+"_first_max_visit"] = 1
    slot["paired_rows"] = []
    if mode == "on":
        for visit, file in enumerate(IDS, 1):
            n = len(body(file))
            for op, (requested, returned) in enumerate(((0, 0), (n+1, n), (1, 0))):
                outer = [-1, 3003 if op == 2 else -1] if side == "H" else [1001, -1]
                slot["paired_rows"].append([visit, file, op, requested, returned, 0,
                                            0, 0, 0, 0, 0, 0, 0, *outer])
    return slot


class Visits(unittest.TestCase):
    def test_read_visit_clocks(self):
        for i in (0, 8, 16, 24):
            metrics(synthetic(i))
        slot = synthetic(0)
        rows = slot["paired_rows"]
        for col, value in ((3, 0), (4, 1), (5, -2), (6, -1), (6, 1002), (7, 1),
                           (8, 1), (9, -1), (12, 4), (13, 1000), (14, 3)):
            with self.subTest(col=col), self.assertRaises(AssertionError):
                bad = rows[1].copy()
                bad[col] = value
                metrics(dict(slot, paired_rows=[rows[0], bad, *rows[2:]]))
        with self.assertRaises(AssertionError):
            metrics(dict(slot, paired_clock=dict(slot["paired_clock"], resolution_ns=0)))
        with self.assertRaises(AssertionError):
            metrics(dict(synthetic(16), paired_rows=rows))
        legacy = synthetic(8)
        legacy["paired_rows"][2][14] = 3002
        with self.assertRaises(AssertionError):
            metrics(legacy)

    def test_read_visit_pairs(self):
        sha = "a"*40
        go = "Independent GO " + sha
        guard(GUARD, sha, sha, sha, go)
        for bad in ("", "Independent GO " + "b"*40, go+"\n"+go):
            with self.assertRaises(AssertionError):
                guard(GUARD, sha, sha, sha, bad)
        for i in range(len(GUARD)):
            with self.assertRaises(AssertionError):
                guard([*GUARD[:i], "different", *GUARD[i+1:]], sha, sha, sha, go)
        for args in ((sha, sha, "b"*40), (sha, "b"*40, sha)):
            with self.assertRaises(AssertionError):
                guard(GUARD, *args, go)
        slot = synthetic(0)
        rows = slot["paired_rows"]
        for invalid in (rows[:-1], [*rows[:3], *rows[:-3]], rows[::-1], [*rows[3:6], *rows[3:]]):
            with self.assertRaises(AssertionError):
                metrics(dict(slot, paired_rows=invalid))
        for key, field, bad in (("paired_summary", "cancelled", 0), ("paired_clock", "first", 1),
                                ("find_stages", "bytes_read", 114493), ("find_stages", "searched", 2500),
                                ("find_stages", "skipped", 1), ("find_stages", "streams", 1),
                                ("paired_ids", 0, IDS[1])):
            broken = synthetic(16)
            broken[key][field] = bad
            with self.assertRaises(AssertionError):
                metrics(broken)

        builds = {k: k for k in SOURCE}
        slots = [synthetic(i) for i in range(64)]
        report(slots, builds, 123, range(64), lambda *_: None)
        # Only the PID changes between the valid schedule and the rejected one.
        first, second = slots[4:6]
        self.assertEqual((first["side"], second["side"]), ("P", "P"))
        second["paired_clock"]["pid"] = first["paired_clock"]["pid"]
        with self.assertRaises(AssertionError):
            report(slots, builds, 123, range(64), lambda *_: None)

    def test_read_visit_report(self):
        self.assertEqual([x[3] for x in PLAN[:16:2]], "PM MP PP MM HP PH HH PP".split())
        self.assertEqual([x[3] for x in PLAN[32:48:2]], "PP HH PH HP MM PP MP PM".split())
        builds = {k: k for k in SOURCE}
        slots = [synthetic(i) for i in range(64)]
        effects = dict(first_hit_us=21, elapsed_us=-22, thread_cpu_us=23,
                       process_cpu_us=-24, git_jobs=25, git_overlap_us=-26,
                       index_jobs=-27, index_overlap_us=28)
        for slot in slots:
            side, pair, pos = slot["side"], slot["order"], slot["position"]
            sign = 1 if slot["group"] == "PM" else -1
            drift = -2 if pair[0] == slot["group"][0] else 3
            def value(effect):
                return 100 + (pos*drift if pair[0] == pair[1] else
                              sign*effect*int(side == slot["group"][1]))
            slot["paired_return"]["callback_ns"] = value(7 if slot["mode"] == "on" else -9)
            scale = 1 if slot["mode"] == "on" else -2
            hit = slot["find_stages"]["first_hit_us"] + value(scale * effects["first_hit_us"])
            slot["find_stages"]["first_hit_us"] = hit
            slot["hit_ms"] = hit / 1000
            if "find_io" in slot:
                slot["find_io"]["first_hit_us"] = hit
            for key in slot["find_worker"]:
                slot["find_worker"][key] += value(scale * effects[key])
            if slot["paired_rows"]:
                rows = slot["paired_rows"]
                rows[0][6] = value(7)
                rows[1][6] = value(-7 if slot["block"] else 7)
                rows[2][6] = value(7 if pair == slot["group"] else -7)
                rows[3][6] = value(3)
                rows[4][6] = value(0)
                # Vary absolute starts independently of the measured deltas.
                # Only the final two visits contribute to session CPU totals.
                for j, r in enumerate(rows[-6:]):
                    base = (1 + slot["index"] + j) * 200_000
                    r[7:12] = [base, 2*base, 0, base + 1000*value(11+j),
                               2*base + 1000*value(-17-j)]
        out = {}
        def run(items):
            report(items, builds, 123, range(64), out.__setitem__)
        run(slots)
        for group, sign in (("PM", 1), ("HP", -1)):
            on, off = out[group+"-on.json"], out[group+"-off.json"]
            self.assertEqual(len(on), 2502)
            self.assertEqual(list(off), ["session"])
            self.assertEqual(off["session"]["callback_return_ns"][-1], -sign)
            self.assertEqual(on["session"]["callback_return_ns"][-1], sign)
            for result, scale in ((on, 1), (off, -2)):
                for key, effect in effects.items():
                    delta = sign * scale * effect
                    block = [delta, delta, -2, 3, 3]
                    self.assertEqual(result["session"][key],
                                     [block, block, 1 if delta > 0 else -1], key)
            self.assertEqual(on[1]["open_elapsed_ns"], [[sign*7, sign*7, -2, 3, 3]]*2 + [sign])
            for op, name in enumerate(OPS):
                for clock, effect in (("user", 11+op), ("system", -17-op)):
                    key = f"{name}_{clock}_ns"
                    self.assertNotIn(key, off["session"])
                    direction = sign if clock == "user" else -sign
                    last = effect + (3 if clock == "user" else -3)
                    for point, delta, count in ((2500, effect, 1), (2501, last, 1),
                                                ("session", effect+last, 2)):
                        diff = sign * delta * 1000
                        expected = [diff, diff, -2000*count, 3000*count, 3000*count]
                        self.assertEqual(on[point][key], [expected, expected, direction])
            for i, op in ((1, "initial_read"), (1, "eof_check"), (2, "open"), (2, "initial_read")):
                self.assertEqual(on[i][op+"_elapsed_ns"][-1], 0)
        for bad in (slots[:-1], slots[::-1], [slots[0], *slots[:-1]],
                    [dict(slots[0], binary="H"), *slots[1:]],
                    [dict(slots[0], paired_launch=slots[1]["paired_launch"]), *slots[1:]]):
            with self.assertRaises(AssertionError):
                run(bad)


if __name__ == "__main__":
    unittest.main()

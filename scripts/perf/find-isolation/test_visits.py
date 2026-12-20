"""Run the #166 decoder controls on both T151 writer outputs."""
import json
from pathlib import Path
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
from test_observer import emit
from measure import records
from pairs import IDS
from sources import Invalid
from visit_binding import LIMIT
from visits import decode


class Visits(unittest.TestCase):
    def test_isolated_visit_records(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp).resolve()
            pid, log, _ = emit(root)
            logs = {}
            records(log.encode(), logs)
            on = decode(root/"on", 7, "on", logs)
            off = decode(root/"off", 7, "off", logs)
            self.assertEqual(off, dict(on, visits=[]))
            self.assertEqual(on["callback_return_ns"], 42)
            self.assertEqual(len(on["visits"]), 2501)
            self.assertEqual(on["ids"], IDS)
            self.assertEqual(on["pid"], pid)
            expected_visit = {}
            for op, elapsed in (("metadata", 3), ("open", 0), ("initial_read", 1), ("eof_check", 2)):
                expected_visit[op + "_elapsed_ns"] = elapsed
                expected_visit[op + "_user_ns"] = 1000
                expected_visit[op + "_system_ns"] = 2000
            for visit in on["visits"]:
                self.assertEqual(visit, expected_visit)
            for mode, other in (("on", "off"), ("off", "on")):
                for ticket, claimed, evidence in [(8, mode, logs), (7, other, logs), (7, mode, {})]:
                    with self.assertRaises(Invalid):
                        decode(root/mode, ticket, claimed, evidence)

            def reject(data, mode="on", expected=logs):
                (root/"bad").write_bytes(data)
                with self.assertRaises((Invalid, ValueError)):
                    decode(root/"bad", 7, mode, expected)

            for mode in ("on", "off"):
                raw = (root/mode).read_bytes()
                lines = raw.splitlines(keepends=True)
                header, ids, rows = map(json.loads, lines[:3])
                def bad(h=header, prefix=ids, ops=rows):
                    reject(b"".join(json.dumps(x).encode()+b"\n" for x in (h, prefix, ops))
                           + b"".join(lines[3:]), mode)
                for col, value in [(2,0), (3,int(mode=="off")), (4,0), (5,1), (6,1), (7,0),
                                   (8,2), (9,0), (10,1), (11,0), (12,39999), (13,6000), (18,1)]:
                    with self.subTest(mode=mode, header=col):
                        bad(h=[*header[:col], value, *header[col+1:]])
                bad(prefix=[ids[1], ids[0], *ids[2:]])
                bad(prefix=[False, *ids[1:]])
                reject(raw[:-1], mode)
                reject(raw+raw, mode)
                for line in lines[3:]:
                    reject(raw.replace(line, b"private/path\r" + line), mode)
                    reject(raw.replace(line, line[:-1] + b"\r\n"), mode)
                    reject(raw.replace(line, line[:-1] + b" private/path\n"), mode)
                reject(raw.replace(lines[0], lines[0][:-1] + b"\r\n"), mode)
                if mode == "off":
                    bad(ops=[[1]*15])
                    continue
                bad(ops=rows[:-1])
                bad(ops=[rows[1], rows[0], *rows[2:]])
                bad(ops=[*rows[:4], *rows[:-4]])
                for i, col, value in [(0,0,2), (0,1,ids[1]), (0,4,0), (1,2,1), (2,3,1), (2,4,1),
                                      (3,4,1), (0,5,1), (1,6,3002), (0,7,1001), (1,8,1),
                                      (0,9,1), (0,10,2**64), (0,11,-1), (2,12,1), (0,13,3000),
                                      (1,13,3000), (2,14,-1), (3,14,50000000), (1,10,3999), (0,6,True), (0,6,1.0)]:
                    with self.subTest(i=i, col=col, value=value):
                        row = rows[i].copy()
                        row[col] = value
                        bad(ops=[*rows[:i], row, *rows[i+1:]])

                # Distinguish each operation's CPU fields and visit index.
                # Move part of each delta into the following gap.
                changed = [r.copy() for r in rows]
                expected = [expected_visit.copy() for _ in ids]
                for j, op in enumerate(("metadata", "open", "initial_read", "eof_check")):
                    row = changed[4*j+j]
                    row[10] -= 1000
                    row[11] -= 1000
                    expected[j][op + "_user_ns"] = 0
                    expected[j][op + "_system_ns"] = 1000
                rounded = json.dumps(changed).encode() + b"\n"
                (root/"rounded").write_bytes(raw.replace(lines[2], rounded))
                self.assertEqual(decode(root/"rounded", 7, mode, logs)["visits"], expected)

                # The open cannot fit at all, or would need the very same
                # gap as the following read. No outer cost or maximum changes.
                for gaps in [(0, 0), (0, 3001, 0)]:
                    changed = [r.copy() for r in rows]
                    for row, gap in zip(changed[1:], gaps):
                        row[14] = gap
                    bad(ops=changed)
                # The last inner stop fits, but the outer EOF call has
                # to use time after it because its leading gap is zero.
                changed = [r.copy() for r in rows]
                changed[-1][14] = 0
                changed[-2][14] += 40_000_999 - sum(r[6] + r[14] for r in changed)
                bad(ops=changed)

                # A 7,000 ns CPU span needs at least 5,001 ns. Only
                # 3,502 ns follow the read stop and 3,503 ns precede
                # the open start. Charge both extensions to one deadline.
                for early, late in [(False, True), (True, False), (True, True)]:
                    with self.subTest(early=early, late=late):
                        changed = [r.copy() for r in rows]
                        changed[-2][14] += 40_000_999 - sum(r[6] + r[14] for r in changed)
                        if late:
                            changed[-1][7] += 2000
                            changed[-1][10] += 4000
                        if early:
                            changed[0][7] -= 4000
                            changed[0][10] -= 2000
                        bad(ops=changed)
                        extra = (1498 if early else 0) + (1499 if late else 0)
                        changed[-2][14] -= extra - 1
                        bad(ops=changed)
                        changed[-2][14] -= 1
                        rounded = json.dumps(changed).encode() + b"\n"
                        (root/"rounded").write_bytes(raw.replace(lines[2], rounded))
                        result = decode(root/"rounded", 7, mode, logs)
                        self.assertEqual(result["visits"][-1]["eof_check_user_ns"],
                                         3000 if late else 1000)
                        self.assertEqual(result["visits"][0]["metadata_user_ns"],
                                         3000 if early else 1000)

                        if late and not early:
                            # Same exact-fit rows, prefix and logs. Only the
                            # callback tail changes the worker deadline.
                            fit = (root/"rounded").read_bytes()
                            for tail in (5000, 5001):
                                h = header.copy()
                                h[13] = tail
                                data = fit.replace(lines[0], json.dumps(h).encode() + b"\n")
                                if tail == 5001:
                                    reject(data)
                                else:
                                    (root/"tail").write_bytes(data)
                                    self.assertEqual(decode(root/"tail", 7, mode, logs),
                                                     dict(result, callback_return_ns=tail))

                # 6,000 ns combined exceeds the 3,001 ns call even with
                # rounding. The worker still has 985 us to spare.
                for col in (10, 11):
                    for stop in (10**12, rows[-1][col] + 991_000, rows[-1][col] + 3000):
                        last = rows[-1].copy()
                        last[col] = stop
                        bad(ops=[*rows[:-1], last])

                # 5,000 ns fits by one ns. Moving one ns of outer time to
                # the first EOF preserves totals and the first maximum.
                changed = [r.copy() for r in rows]
                changed[-1][10] += 2000
                rounded = json.dumps(changed).encode() + b"\n"
                (root/"rounded").write_bytes(raw.replace(lines[2], rounded))
                result = decode(root/"rounded", 7, mode, logs)
                self.assertEqual(result["visits"][-1]["eof_check_user_ns"], 3000)
                self.assertEqual(result["visits"][-1]["eof_check_system_ns"], 2000)
                for du, ds in ((5000, 0), (0, 5000)):
                    last = changed[-1].copy()
                    last[10:12] = [last[7] + du, last[8] + ds]
                    bad(ops=[*changed[:-1], last])
                changed[-1][13] -= 1
                changed[3][13] += 1
                bad(ops=changed)

                # Four individually valid 5,000 ns calls need more than
                # 16,503 ns of wall time. Repeat across the last file
                # boundary, carrying the offset through the remaining rows.
                for count in (4, 6):
                    changed = [r.copy() for r in rows]
                    for k, row in enumerate(changed[-count:]):
                        row[7] += 2000 * min(k, 4)
                        row[10] += 2000 * min(k + 1, 4)
                    bad(ops=changed)

                # A jump between two tied calls can use only their gap.
                # Leave 3,001 ns for a 5,000 ns jump, then remove one ns.
                changed = [r.copy() for r in rows]
                before, after = changed[-2:]
                before[10:12] = before[7:9]
                after[7:9] = after[10:12] = [before[10] + 3000, before[11] + 2000]
                after[14] = 3001
                rounded = json.dumps(changed).encode() + b"\n"
                (root/"rounded").write_bytes(raw.replace(lines[2], rounded))
                result = decode(root/"rounded", 7, mode, logs)
                self.assertEqual(result["visits"][-1]["eof_check_user_ns"], 0)
                self.assertEqual(result["visits"][-1]["eof_check_system_ns"], 0)
                for du, ds in ((5000, 0), (0, 5000)):
                    last = after.copy()
                    last[7:9] = last[10:12] = [before[10] + du, before[11] + ds]
                    bad(ops=[*changed[:-1], last])
                after[14] -= 1
                bad(ops=changed)

                # Keep the 30,012 us span across feasible operations. The
                # worker can report 30,010 us after rounding, but no less.
                opening = rows[1].copy()
                opening[14] = 0  # First outer call starts before its inner clock.
                rounded = json.dumps([rows[0], opening, *rows[2:]]).encode() + b"\n"
                for cpu in (30010, 30009):
                    data = raw.replace(lines[2], rounded).replace(
                        b"thread_cpu_us=31000", f"thread_cpu_us={cpu}".encode())
                    adjusted = {}
                    records(b"\n".join(data.splitlines()[3:]), adjusted)
                    if cpu == 30009:
                        reject(data, expected=adjusted)
                    else:
                        (root/"rounded").write_bytes(data)
                        self.assertEqual(decode(root/"rounded", 7, mode, adjusted), on)

                # Shift the raw maximum to visit two without changing rounded costs.
                rows[1][13] -= 1
                rows[5][13] += 1
                bad()
                rows[1][13] -= 1000
                rows[5][13] += 1000
                changed = raw.replace(lines[2], json.dumps(rows).encode()+b"\n")
                moved = changed.replace(b"open_first_max_visit=1", b"open_first_max_visit=2")
                adjusted = {}
                records(b"\n".join(moved.splitlines()[3:]), adjusted)
                reject(moved, expected=adjusted)
            reject(b"0"*LIMIT+b"\n")


if __name__ == "__main__":
    unittest.main()

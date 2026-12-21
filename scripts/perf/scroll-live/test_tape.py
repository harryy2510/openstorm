"""Drive T184 through the real encoder and pre-GPUI loader. Keep raw rows private."""
from copy import deepcopy
from dataclasses import replace
import json
import os
from pathlib import Path
from struct import pack
import subprocess
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).parent))
from mount import PINS
from tape import prepare
from test_timeline import BASE
from timeline import timeline

MOUNT, LOADER = sys.argv[1:3]


def mounted(mode, order):
    output = subprocess.check_output([MOUNT, mode, order, "R"], timeout=60,
                                     env=dict(os.environ, REUSE_PATH="R"))
    *rows, (count, samples) = map(json.loads, output.splitlines())
    binding = replace(BASE, mode=mode, side="R", source=PINS["B"], launch=f"0-{mode}-RR-0")
    return binding, rows, dict(count=count, lost=0, samples_us=samples, missed=2)


def load(tape, size, candidate=None, *, reject=False, summary=False):
    with tempfile.TemporaryDirectory() as root:
        path = Path(root) / "candidate"
        path.write_bytes(tape.wire if candidate is None else candidate)
        p = subprocess.run([LOADER, path, tape.identity, str(size)] + (["counts"] if summary else []),
                           input=tape.wire, stdout=subprocess.PIPE, timeout=60)
        if p.returncode != (2 if reject else 0):
            raise AssertionError(f"loader status {p.returncode}, expected rejection={reject}")
        return [json.loads(row) for row in p.stdout.splitlines()]


class Playback(unittest.TestCase):
    def live_tape_roundtrip(self):
        for mode in ("on", "off"):
            orders = []
            for order in ("early", "late"):
                b, rows, meta = mounted(mode, order)
                live = timeline(b, rows, **meta)
                live["jobs"][0]["diagnostic"] = "const secret = 42;"
                tape = prepare(b, live, rows, **meta)
                self.assertNotIn(b"const secret", tape.wire)
                self.assertEqual(json.loads(tape.identity), [dict(vars(b), canvas=list(b.canvas)), live["tape"]])
                events = load(tape, b.size)
                self.assertEqual(events, live["projection"])
                orders.append((tape, [a for _, _, k, a in events if k == "painted"]))
                spans = [[2, 4, 3], [6, 8, 1]]
                self.assertEqual([(i, s, a) for i, s, k, a in events if k == "receive"], [
                    (0, "initial", [1, 0, "ok", spans]), (501, "gap", [2, 0, "ok", spans]),
                    (501, "gap", [3, 0, "stopped", None]), (502, "prepaint", [4, 1, "ok", spans]),
                    (1000, "prepaint", [5, 2, "ok", spans])])
                self.assertIn([502, "prepaint", "decision", [4, 2, "stale", True]], events)
                self.assertIn([502, "prepaint", "request", [5, 2, 0, 50, 4]], events)
                self.assertIn([7, "dispatch", "miss", []], events)
                self.assertEqual(events[-1], [1001, "gap", "clamp", [6]])
                self.assertIn([1001, "prepaint", "request", [6, 2, 0, 50, 0]], events)
                tied = [r for r in rows if r[3] == 502 and
                        (r[5] == "receive" or r[7] == ["preparation"])]
                self.assertEqual(len(set(r[1] for r in tied)), 1)
                self.assertEqual([r[5] for r in tied], ["receive", "enter", "leave"]
                                 if order == "early" else ["enter", "leave", "receive"])
                for r in rows:
                    r[1] *= 2
                    r[2] *= 2
                meta["samples_us"] = [v * 2 // 1000 for v in live["frames"] if v is not None]
                self.assertEqual(prepare(b, live, rows, **meta), tape)
                next(r for r in rows if r[5] == "receive" and r[7][0] == 5)[7][3] = []
                empty = timeline(b, rows, **meta)
                events = load(prepare(b, empty, rows, **meta), b.size)
                self.assertIn([1000, "prepaint", "receive", [5, 2, "ok", []]], events)
                kinds = [[i, i+1, 21-i] for i in range(22)]
                next(r for r in rows if r[5] == "receive" and r[7][0] == 5)[7][3] = kinds
                colored = timeline(b, rows, **meta)
                events = load(prepare(b, colored, rows, **meta), b.size)
                self.assertIn([1000, "prepaint", "receive", [5, 2, "ok", kinds]], events)
                print("live_tape_roundtrip", mode, order, live["tape"][:12],
                      "gap=501 stale=4 pending=6", flush=True)
            self.assertNotEqual(orders[0][0].wire, orders[1][0].wire)
            self.assertEqual(orders[0][1], orders[1][1])

    def live_tape_limits(self):
        b, rows, meta = mounted("on", "early")
        live = timeline(b, rows, **meta)
        tape = prepare(b, live, rows, **meta)
        replay = [deepcopy(r) for r in rows if r[5] not in ("start", "finish")]
        for i, row in enumerate(replay):
            row[0], row[2] = i, row[1] - (replay[i-1][1] if i else 0)
        played = timeline(b, replay, replay=live, **dict(meta, count=len(replay)))
        altered = deepcopy(live)
        altered["projection"][0][3][3] -= 1
        for bad in (played, altered, dict(live, tape="0"*64)):
            with self.assertRaises(ValueError):
                prepare(b, bad, rows, **meta)
        for other in (replace(b, launch="0-on-RR-1"), replace(b, binary="9"*64),
                      replace(b, canvas=(0, 0, 800, 550, 1))):
            with self.assertRaises(ValueError):
                prepare(other, live, rows, **meta)
            swapped = prepare(other, timeline(other, rows, **meta), rows, **meta)
            load(tape, b.size, swapped.wire, reject=True)
            load(replace(tape, identity=swapped.identity), b.size, reject=True)

        wire = tape.wire
        start = 14 + len(tape.identity)
        request = start + 4
        receive = request + 40 + 4
        span = receive + 21
        for bad in (wire[:-1], wire + b"!", wire + wire, wire[:start] + wire[start:start+44] + wire[start:]):
            load(tape, b.size, bad, reject=True)
            load(replace(tape, wire=bad), b.size, reject=True)
        for pos, value in [(start - 4, pack("<I", 2**32-1)), (start + 3, b"\xff"),
                           (request + 24, pack("<Q", 2**64-1)), (span + 8, b"\x16"),
                           (span, pack("<II", 3, 3)), (span + 9, pack("<I", 3)),
                           (span + 4, pack("<I", 51)), (receive + 17, pack("<I", 2**32-1))]:
            bad = wire[:pos] + value + wire[pos+len(value):]
            load(replace(tape, wire=bad), b.size, reject=True)
        # Valid runs but the retained bytes differ, including a changed token kind.
        load(tape, b.size, wire[:span+8] + b"\x04" + wire[span+9:], reject=True)
        subprocess.run([LOADER], timeout=30, check=True)
        self.capacity()

    def capacity(self):
        b, rows, meta = mounted("on", "late")
        b = replace(b, size=8 << 20)
        # Replace the first accepted gap's follow-ups with a long chain.
        # All clocks can tie. Leave the last child pending at the clamp.
        gap = next(i for i, r in enumerate(rows) if r[5] == "request" and r[7][0] == 3)
        rows = rows[:gap]
        def emit(k, *args):
            rows.append([len(rows), 0, 0, 501, "gap", k, 0, list(args)])
        runs = [[i, i+1, i % 22] for i in range(250_000)]
        for job in range(3, 2005):
            emit("request", job, 0, 0, 262144, job-1)
            emit("invalidate", job-1, 1)
            if job == 2004:
                break
            emit("start", job)
            emit("finish", job, "ok")
            emit("receive", job, 0, "ok", runs if job < 6 else runs[:-4] if job == 6 else [])
            emit("decision", job, 0, "accepted", True)
        for step in range(502, 1002):
            rows.append([0, 0, 0, step-1, "gap", "dispatch", 0, []])
            if step < 1001:
                rows.append([0, 0, 0, step, "dispatch", "miss", 0, []])
        rows.extend([[0, 0, 0, 1001, stage, kind, 0, args] for stage, kind, args in [
            ("dispatch", "prepaint", []), ("prepaint", "paint", []),
            ("paint", "painted", [2003, 0, 262144, 71, 0, 91]), ("gap", "clamp", [2004])]])
        pending_start = [0, 0, 0, 1001, "gap", "start", 0, [2004]]
        if len(rows) % 2:
            rows.insert(-1, pending_start)
        pos = next(i for i, r in enumerate(rows) if r[5] == "leave" and r[7] == ["preparation"])
        rows[pos:pos] = [[0, 0, 0, 1, "prepaint", k, 0, ["native"]]
                         for _ in range((500_000-len(rows))//2) for k in ("enter", "leave")]
        for i, row in enumerate(rows):
            row[0:3] = [i, 0, 0]
            row[6] = 0
        meta.update(count=500_000, samples_us=[0]*499, missed=501)
        live = timeline(b, rows, **meta)
        tape = prepare(b, live, rows, **meta)
        self.assertEqual(load(tape, b.size, summary=True),
                         [[len(live["projection"]), 2003, 1_000_000]])
        # Also hit the Rust limits independently of the Python checks. Give
        # the decoder identical streams so that only structural checks apply.
        wire = tape.wire
        request = pack("<HBBQQQQQ", 501, 1, 0, 3, 0, 0, 262144, 2)
        at = wire.index(request) + 4 + 24
        load(replace(tape, wire=wire[:at] + pack("<Q", 262145) + wire[at+8:]),
             b.size, reject=True, summary=True)
        receipt = pack("<HBBQQB", 501, 1, 2, 6, 0, 1)
        at = wire.index(receipt) + len(receipt)
        extra = pack("<I", 249997) + wire[at+4:at+4+9*249996] + pack("<IIB", 249996, 249997, 0)
        load(replace(tape, wire=wire[:at] + extra + wire[at+4+9*249996:]),
             b.size, reject=True, summary=True)
        # Finish 2004 and issue one more request before the clamp.
        at = wire.index(pack("<HBBQQQQQ", 501, 1, 0, 2004, 0, 0, 262144, 2003)) + 44 + 20
        child = (pack("<HBBQQBI", 501, 1, 2, 2004, 0, 1, 0)
                 + pack("<HBBQQBB", 501, 1, 3, 2004, 0, 0, 1)
                 + pack("<HBBQQQQQ", 501, 1, 0, 2005, 0, 0, 262144, 2004)
                 + pack("<HBBQQ", 501, 1, 4, 2004, 1))
        n = 10 + len(tape.identity)
        bad = (wire[:n] + pack("<I", len(live["projection"])+4) + wire[n+4:at] + child
               + wire[at:-8] + pack("<Q", 2005))
        load(replace(tape, wire=bad), b.size, reject=True, summary=True)
        if rows[-2] is pending_start:
            rows.pop(-2)
            rows[pos:pos] = deepcopy(rows[pos:pos+2])
        else:
            rows.insert(-1, pending_start)
        for i, r in enumerate(rows):
            r[0] = i
        with self.assertRaises(ValueError):
            timeline(b, rows, **dict(meta, count=500_001))
        # The remaining limits are independent of the raw event count.
        rows = [r for r in rows if r[7] != ["native"] and r is not pending_start]
        for i, r in enumerate(rows):
            r[0] = i
        meta["count"] = len(rows)
        for kind, job, index, value in (("receive", 6, 3, runs[:-3]),
                                         ("request", 3, 3, 262145)):
            args = next(r[7] for r in rows if r[5] == kind and r[7][0] == job)
            old, args[index] = args[index], value
            with self.assertRaises(ValueError):
                timeline(b, rows, **meta)
            args[index] = old
        # Change the pending request to job 2005 after acceptance of job 2004.
        at = next(i for i, r in enumerate(rows) if r[5] == "request" and r[7][0] == 2004)
        rows[at+2:at+2] = [[0, 0, 0, 501, "gap", k, 0, a] for k, a in [
            ("start", [2004]), ("finish", [2004, "ok"]), ("receive", [2004, 0, "ok", []]),
            ("decision", [2004, 0, "accepted", True]), ("request", [2005, 0, 0, 262144, 2004]),
            ("invalidate", [2004, 1])]]
        rows[-1][7] = [2005]
        rows[-2][7][0] = 2004
        for i, r in enumerate(rows):
            r[0] = i
        with self.assertRaises(ValueError):
            timeline(b, rows, **dict(meta, count=len(rows)))
        print("live_tape_limits exact and +1 events=500000 jobs=2004 runs=1000000 window=262144", flush=True)


if __name__ == "__main__":
    result = unittest.TextTestRunner(verbosity=2).run(unittest.TestSuite(
        Playback(name) for name in ("live_tape_roundtrip", "live_tape_limits")))
    sys.exit(not result.wasSuccessful())

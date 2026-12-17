from pathlib import Path
import struct
import unittest
from unittest.mock import patch
import measure
from measure import cpu_window, native_thread
from wake import (BLOCK, EXIT, LOSS, NEW, READY, SWITCH, TIMER, WRITE, Event, Unsupported,
                  join, prove, summarize)


def event(ns, code, a=0, b=0, c=0, who=(1, 10)):
    return Event(ns, *who, code, a, b, c)


TARGET = 2, 20
WRITER = 1, 10
ANCHORS = [(193, 100, 102), (194, 198, 200)]
TRACE = [
    event(1, WRITE + 1, 193), event(2, WRITE + 2),
    event(3, NEW, 20, 2), event(4, SWITCH, 0, 20),
    event(8, BLOCK, who=TARGET), event(10, SWITCH, 0, 10, who=TARGET),
    event(11, WRITE + 1, 24), event(13, READY, 20), event(14, WRITE + 2),
    event(15, SWITCH, 0, 20), event(25, SWITCH, 0, 10, who=TARGET),
    event(27, SWITCH, 0, 20), event(28, BLOCK, who=TARGET),
    event(32, SWITCH, 0, 10, who=TARGET),
    event(50, TIMER + 1, 7), event(51, READY, 20, 0, 1), event(52, TIMER + 2, 7),
    event(55, SWITCH, 0, 20), event(67, SWITCH, 0, 10, who=TARGET),
    event(69, EXIT, 20), event(99, WRITE + 1, 194),
]


def read(trace=TRACE, anchors=ANCHORS, coverage=(106, 166)):
    return join(trace, TARGET, WRITER, anchors, coverage)


class Wake(unittest.TestCase):
    def test_one_launch(self):
        workflow = Path(".github/workflows/idle-source.yml").read_text()
        self.assertIn("  pull_request:\n    types: [opened]\n", workflow)
        self.assertIn("github.run_attempt == 1", workflow)

    def test_control_before_build(self):
        full = dict(explicit=True, timer=True, unrelated=True, native_id=True, clock_error_ns=0)
        for missing in full:
            proof = {k: v for k, v in full.items() if k != missing}
            with patch.dict(measure.data, {"control": proof}), patch.object(measure, "save") as save, \
                    patch.object(measure, "capture") as capture, patch.object(measure, "builds") as builds, \
                    patch.object(measure, "sample") as sample:
                measure.main()
                capture.assert_called_once_with(measure.control, None)
                save.assert_called_with("unsupported, attribution open")
                builds.assert_not_called()
                sample.assert_not_called()

    def test_native_thread_identity(self):
        def info(pid, flavor, tid, out, length):
            if flavor in (6, 28):
                out[0] = 0xFFFF if flavor == 6 else 20
                return 8
            self.assertEqual((pid, flavor, tid), (2, 15, 20))
            out.raw = struct.pack("=QQ8i64s", 80, 90, *([0] * 8), b"main")
            return length

        for expected in (20, None):
            self.assertEqual(native_thread(info, 2, expected), ((20, 80, 90), 0))
        with self.assertRaises(Unsupported):
            native_thread(info, 2, 0xFFFF)
        with self.assertRaises(Unsupported):
            native_thread(lambda *args: 0, 2, 20)

    def test_process_age_endpoints(self):
        def point(ms, cpu):
            t = ms * 1_000_000
            return dict(start=t, end=t + 1_000_000, birth=0, process_ns=[cpu, 1],
                        main=(20, cpu, 0))
        first, last = point(5500, 1), point(35501, 20)
        reads = [dict(window=4, point=point(t, u)) for t, u in
                 [(5501, 2), (5700, 1), (7900, 3), (7999.5, 4), (8000, 5)]]
        result = cpu_window(first, last, 4, reads)
        self.assertEqual(result["coverage_ns"], 2_499_000_000)
        self.assertEqual(result["accepted"], [0, 2])
        self.assertEqual(result["cpu_coverage_ns"], 2_398_000_000)
        self.assertEqual([r.get("rejected") for r in reads],
                         [None, "clock regression", None, "boundary", "late"])
        self.assertEqual(cpu_window(first, last, 12, reads)["cpu_coverage_ns"], 0)
        self.assertEqual(cpu_window(point(8500, 2), last, 4, [])["coverage_ns"], 0)

    def test_wake_source_control(self):
        rows, _ = read()
        prove(rows, [("write", 110, 117, WRITER, 24), ("timeout", 140, 160, None, None)])
        for wrong in [("write", 110, 117, (1, 11), 24), ("write", 110, 117, WRITER, 25),
                      ("timeout", 110, 117, None, None), ("write", 140, 160, WRITER, 24)]:
            with self.assertRaises(Unsupported):
                prove(rows, [wrong])
        with self.assertRaises(Unsupported):
            join(TRACE, (2, 21), WRITER, ANCHORS, (103, 180))

    def test_missing_callout_end(self):
        with self.assertRaises(Unsupported):
            read(TRACE[:16] + TRACE[17:])

    def test_wake_source_join(self):
        rows, _ = read()
        self.assertEqual(summarize(rows, 103, 163, 0), {
            "wakes": {"timeout": 1, "unknown": 1},
            "running_ns": {"unknown": 21, "boundary": 8}, "total_ns": 29})
        for bad in [event(13, READY, 20), event(13, LOSS), event(13, NEW, 20, 2),
                    event(13, BLOCK, who=(99, 20))]:
            with self.assertRaises(Unsupported):
                read(TRACE[:8] + [bad] + TRACE[8:])
        with self.assertRaises(Unsupported):
            read(TRACE[:7] + TRACE[8:])
        with self.assertRaises(Unsupported):
            read(anchors=[ANCHORS[0], (194, 205, 206)])
        with self.assertRaisesRegex(Unsupported, "invalid target lifetime"):
            read([e for e in TRACE if e.ns not in (55, 67)])
        for interval in ((102, 166), (106, 180)):
            with self.assertRaisesRegex(Unsupported, "outside target lifetime"):
                read(coverage=interval)


if __name__ == "__main__":
    unittest.main()

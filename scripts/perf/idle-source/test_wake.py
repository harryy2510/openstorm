import unittest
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


def read(trace=TRACE, anchors=ANCHORS):
    return join(trace, TARGET, WRITER, anchors, (103, 180))


class Wake(unittest.TestCase):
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


if __name__ == "__main__":
    unittest.main()

"""Synthetic #166 clocks. No sidecar, observer or capture."""
from pathlib import Path
import sys
import tracemalloc
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
from visit_schedule import check_schedule
from sources import Invalid

DEADLINE = 40_000_999


def operations():
    # The 15 columns and clock values of #166 visit_tests.rs:107-115.
    rows = []
    for i in range(10004):
        op = (3, 0, 1, 2)[i % 4]
        cpu = 100_000_000 + i * 1000
        rows.append([i // 4 + 1, i // 4, op, 0, 0, 0, op, cpu, 2 * cpu, 0,
                     cpu + 1000, 2 * cpu + 2000, 0, 3001, 3500 if i else 0])
    return rows


def inner(rows):
    return sum(row[6] + row[14] for row in rows)


def mirror(rows):
    result = []
    gap = 0
    for row in reversed(rows):
        copy = row.copy()
        copy[7:9] = [10**12 - value for value in row[10:12]]
        copy[10:12] = [10**12 - value for value in row[7:9]]
        copy[14], gap = gap, row[14]
        result.append(copy)
    return result


class Visits(unittest.TestCase):
    def reject(self, rows, deadline=DEADLINE):
        with self.assertRaises(Invalid):
            check_schedule(rows, deadline)

    def exact(self, rows, deadline):
        self.assertEqual(check_schedule(rows, deadline), deadline)
        self.reject(rows, deadline - 1)

    def test_isolated_visit_schedule(self):
        class Counted(list):
            reads = 0

            def __iter__(self):
                for row in super().__iter__():
                    self.reads += 1
                    yield row

            def __reversed__(self):
                for row in super().__reversed__():
                    self.reads += 1
                    yield row

        rows = Counted(operations())
        # Exclude input allocation. Even one list of 10,004 references
        # would exceed this bound on the 64-bit agent-scripts runner.
        tracemalloc.start()
        try:
            span = check_schedule(rows, DEADLINE)
            peak = tracemalloc.get_traced_memory()[1]
        finally:
            tracemalloc.stop()
        self.assertEqual(rows.reads, 2 * 10004)
        self.assertLess(peak, 64 * 1024)
        self.assertEqual(span, inner(rows))

        for gaps in [(0, 0), (0, 3001, 0)]:
            changed = operations()
            for row, gap in zip(changed[1:], gaps):
                row[14] = gap
            self.reject(changed)
        rows = operations()
        rows[1][14] = 0
        self.assertEqual(check_schedule(rows, DEADLINE), inner(rows) + 2998)
        rows = operations()
        rows[-1][14] = 0
        rows[-2][14] += DEADLINE - inner(rows)
        self.reject(rows)
        self.exact(rows, DEADLINE + 2999)

        for early, late in [(False, True), (True, False), (True, True)]:
            with self.subTest(early=early, late=late):
                rows = operations()
                rows[-2][14] += DEADLINE - inner(rows)
                if late:
                    rows[-1][7] += 2000
                    rows[-1][10] += 4000
                if early:
                    rows[0][7] -= 4000
                    rows[0][10] -= 2000
                self.reject(rows)
                extra = 1498 * early + 1499 * late
                rows[-2][14] -= extra - 1
                self.reject(rows)
                rows[-2][14] -= 1
                self.exact(rows, DEADLINE)

        for col in (10, 11):
            rows = operations()
            for stop in (10**12, rows[-1][col] + 991_000, rows[-1][col] + 3000):
                rows[-1][col] = stop
                self.reject(rows)
        for count in (4, 6):
            rows = operations()
            for k, row in enumerate(rows[-count:]):
                row[7] += 2000 * min(k, 4)
                row[10] += 2000 * min(k + 1, 4)
            self.reject(rows)
            self.reject(mirror(rows))

    def test_isolated_visit_components(self):
        for du, ds, fit in [(3000, 2000, 3001), (5000, 0, 4001), (0, 5000, 4001)]:
            for gap in (False, True):
                with self.subTest(user=du, system=ds, gap=gap):
                    rows = operations()
                    before, after = rows[-2:]
                    if gap:
                        before[10:12] = before[7:9]
                        after[7:9] = after[10:12] = [before[10] + du, before[11] + ds]
                    else:
                        after[10:12] = [after[7] + du, after[8] + ds]
                    for size in {3000, 3001, fit - 1, fit}:
                        after[14 if gap else 13] = size
                        if not gap:
                            rows[3][13] = 3001 + (size == 3000)
                        for case in (rows, mirror(rows)):
                            if size < fit:
                                self.reject(case)
                            else:
                                self.assertLessEqual(check_schedule(case, DEADLINE), DEADLINE)

        # Neither adjacent jump needs the whole allowance. Across the
        # middle sample, only one quantum is available for the full span.
        for axis in (7, 8):
            rows = operations()[2:5]
            for i, row in enumerate(rows):
                row[6:] = [0] * 9
                row[axis] = row[axis + 3] = (0, 3000, 5000)[i]
                row[14] = (0, 2500, 1501)[i]
            self.exact(rows, 4001)
            rows[-1][14] -= 1
            self.reject(rows)
            self.reject(mirror(rows))

        # A forced user delay before the second call's first CPU sample
        # must also delay its system work. The combined bound alone needs
        # 8,001 ns. Sharing the middle sample needs 4,001 + 4,001.
        rows = operations()[:2]
        rows[0][6:] = [0] * 9
        rows[1][6:] = [0, 5000, 0, 0, 5000, 5000, 0, 4001, 4001]
        self.exact(rows, 8002)
        self.exact(mirror(rows), 8002)


if __name__ == "__main__":
    unittest.main()

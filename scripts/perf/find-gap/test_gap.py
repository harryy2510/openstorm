import sys
import unittest
from dataclasses import replace
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from gap import SOURCE, Interval, Sample, bounds, contrast, contrasts, sources, table


class FindGap(unittest.TestCase):
    def test_find_gap_sources(self):
        raw = SOURCE.read_bytes()
        rows = sources(raw)
        self.assertEqual([s.first for s in rows.values()],
                         [127680, 94250, 148079, 60017, 64130, 84175])
        lines = raw.splitlines(keepends=True)
        for invalid in (
            lines[:2] + lines[6:10] + lines[2:6] + lines[10:],  # swapped rounds
            lines[:2] + lines[6:10] + lines[6:],               # duplicate
            lines[:2] + lines[6:],                              # missing
            lines + lines[2:6],                                 # extra
            lines[:1] + lines[14:] + lines[1:14],               # swapped roles
        ):
            with self.assertRaises(ValueError):
                sources(b"".join(invalid))
        for old, new in (
            ("50657954491 1", "50657954491 2"), ("098da92", "48ecfd0"),
            ("50656795175", "50657954491"), ("candidate", "baseline"),
            ("94.25", "94.26"), ("find-in-files-0", "find-in-files-1"),
            ("find_stages first_hit_us=127680", "find_stages first_hit_us=127681"),
            ("find_io first_hit_us=127680", "find_io first_hit_us=127681"),
            ("visited=2501", "visited=2500"), ("searched=2501", "searched=2500"),
            ("streams=0", "streams=1"), ("skipped=0", "skipped=1"),
            ("bytes_read=114494", "bytes_read=114495"),
            ("open_count=2501", "open_count=2502"),
            ("initial_read_count=2501", "initial_read_count=2502"),
            ("eof_check_count=2501", "eof_check_count=2502"),
            ("open_read_us=95574", "open_read_us=95576"),
            ("metadata_us=23086", "metadata_us=33086"),
            ("open_first_max_visit=436", "open_first_max_visit=437"),
            ("open_max_us=1214", "open_max_us=1215"),
            ("elapsed_us=127700", "elapsed_us=127701"),
            ("thread_cpu_us=120536", "thread_cpu_us=120535"),
            ("process_cpu_us=127048", "process_cpu_us=127047"),
            ("git_overlap_us=17415", "git_overlap_us=17416"),
            ("index_jobs=0", "index_jobs=0 index_jobs=0"),
        ):
            with self.subTest(old=old):
                self.assertIn(old.encode(), raw)
                with self.assertRaises(ValueError):
                    sources(raw.replace(old.encode(), new.encode(), 1))

    def test_find_gap_bounds(self):
        rows = sources(SOURCE.read_bytes())
        gaps = contrasts(rows)
        self.assertEqual(len(gaps), 9)
        self.assertEqual(table(rows).count("| yes |"), 3)
        pair = gaps[1, 2]
        self.assertEqual([pair[k].shown for k in ("first", "metadata", "open",
                                                  "initial", "eof", "slice")],
                         [10075, 6952, 252, 2459, -216, 695])
        self.assertEqual(pair["outside"], Interval(7832, 7829004, 7834996))
        self.assertEqual(pair["remainder"], Interval(-67, -70996, -63004))
        for key in pair:
            negatives = sum(row[key].high < 0 for row in gaps.values())
            self.assertEqual(negatives, int(key in ("eof", "remainder")), key)
            for (i, j), row in gaps.items():
                value = row[key]
                self.assertTrue(value.low > 0 or value.high < 0)
                reverse = contrast(rows["main", j], rows["pr", i])[key]
                self.assertEqual(reverse, Interval(-value.shown, -value.high, -value.low))

    def test_find_gap_bounds_rounding(self):
        zero = Sample(first=30, metadata=3, open=5, initial=3, eof=2, slice=1, joint=10)
        one = replace(zero, joint=11)
        two = replace(zero, joint=12)
        self.assertEqual(bounds(zero)["reads"], Interval(5, 5000, 5999))
        self.assertEqual(bounds(one)["reads"], Interval(5, 5001, 6998))
        self.assertEqual(bounds(two)["reads"], Interval(5, 6001, 6998))
        self.assertEqual(bounds(two)["remainder"], Interval(14, 11005, 14999))
        self.assertEqual(bounds(two)["outside"], Interval(25, 23002, 24998))
        tight = bounds(replace(zero, first=14))
        self.assertEqual(tight["remainder"], Interval(0, 0, 999))
        self.assertEqual(tight["outside"], Interval(9, 9000, 9999))
        for bad in (replace(zero, joint=9), replace(zero, joint=13), replace(zero, first=13)):
            with self.assertRaisesRegex(ValueError, "impossible sum"):
                bounds(bad)
        read_only = replace(zero, initial=10, joint=17, first=37)
        gap = contrast(read_only, zero)
        self.assertGreater(gap["reads"].low, 0)
        self.assertLessEqual(gap["outside"].low, 0)
        self.assertGreaterEqual(gap["outside"].high, 0)
        both = replace(read_only, first=40, metadata=6)
        self.assertGreater(contrast(both, zero)["outside"].low, 0)


if __name__ == "__main__":
    unittest.main()

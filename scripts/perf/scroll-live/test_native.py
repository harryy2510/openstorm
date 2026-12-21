"""Actions compiles the patched counters and the actual editor recorder together."""
from copy import deepcopy
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
import native_patch as patch
from native_work import decode, work
from contrasts import matches
from test_timeline import BASE, OFF
from timeline import timeline


class Native(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        temp = tempfile.TemporaryDirectory()
        cls.addClassCleanup(temp.cleanup)
        cls.root = Path(temp.name)
        for name in ("live.rs", "recorder.rs", "native_controls.rs"):
            (cls.root / name).write_bytes((HERE / name).read_bytes())
        paint = cls.root / "native_paint.rs"
        paint.write_bytes((HERE / paint.name).read_bytes())
        patch.sprites(paint)
        frame = cls.root / "frame.rs"
        frame.write_text(patch.mount.observer())
        patch.editor_hooks(cls.root / "live.rs", frame)
        counters = cls.root / "native.rs"
        counters.write_bytes((patch.NATIVE / "counters.rs").read_bytes())
        patch.hooks.counters(counters)
        patch.bridge(counters)
        # Controlled Instant source, retaining T126's checked subtraction.
        counters.write_text(counters.read_text().replace("Wall::now()", "crate::now()"))
        subprocess.run(["rustc", "--edition=2024", "--test", "native_controls.rs", "-o", "driver"],
                       cwd=cls.root, check=True)

    def launch(self, mode, change=""):
        root = Path(tempfile.mkdtemp(dir=self.root))
        result = subprocess.run([self.root / "driver", "--exact", "callbacks"], cwd=root,
                                env=dict(os.environ, CASE=mode, CHANGE=change), timeout=60, capture_output=True)
        if mode == "reverse":
            self.assertNotEqual(result.returncode, 0)
            self.assertIn(b"wall reversed", result.stdout + result.stderr)
            return
        self.assertEqual(result.returncode, 0, (result.stdout + result.stderr)[-1500:])
        if mode in ("limits", "overflow", "wall", "cpu"):
            self.assertIn(b"1 passed", result.stdout)
            return
        *journal, count = map(json.loads, (root / "journal").read_text().splitlines())
        steps = []
        for i, line in enumerate((root / "steps").read_text().splitlines()):
            elapsed, v, d, ink, geometry = json.loads(line)
            span = lambda n: [10*n, min(10*n+36, 10001)]
            steps.append(dict(index=i, before=span(i), after=span(i+1), elapsed_ns=elapsed,
                              native=v, details=d, submissions=ink, geometry=geometry))
        return dict(steps=steps, enabled=mode == "on", overflow=False, clamp=[10000, 10001],
                    journal=journal, count=count)

    def live_native_costs(self):
        traced, off = self.launch("on"), self.launch("off")
        self.launch("reverse")
        self.launch("wall")
        self.launch("cpu")
        self.launch("limits")
        self.launch("overflow")
        # Six sync, twenty platform, four preparation, five residual, forty
        # raster and 1,900 + two per row in paint. Round the sum only.
        raw = [1975 + 2*min(36, 10001-10*i) if i != 8 else None for i in range(1, 1001)]
        raw[1] = 0  # Both native and raster pairs tie on the second movement.
        samples = [v//1000 for v in raw if v is not None]
        a = decode(BASE, traced, samples, 1)
        b = decode(OFF, off, samples, 1)
        self.assertEqual(a["frames"], raw)
        self.assertEqual(b["frames"], raw)
        self.assertEqual([x["geometry"] for x in traced["steps"]], [x["geometry"] for x in off["steps"]])
        self.assertEqual([r for r in a["projection"] if r[3] != ["sync"]], b["projection"])
        self.assertEqual(b["costs"], {})
        self.assertTrue(all(r[6] is None for r in off["journal"]))
        self.assertNotIn(8, a["costs"])
        self.assertNotIn(1001, a["costs"])
        self.assertFalse(any(r[3] == 1001 and r[5] == "enter" for r in traced["journal"]))
        self.assertEqual((a["costs"][2]["wall_native"], a["costs"][2]["cpu_raster"]), (0, 0))
        c = a["costs"][1]
        self.assertEqual([c["wall_"+k] for k in ("native", "preparation", "sync", "paint", "raster", "residual")],
                         [20, 4, 6, 1972, 40, 5])
        self.assertEqual((c["cpu_native"], c["cpu_raster"], c["worker_overlap"]), (10, 20, 2047))
        self.assertEqual((c["overlap_native"], c["overlap_raster"]), (20, 40))
        print("live_native_costs step=1 elapsed=2047ns native=20ns raster=40ns overlap=2047ns", flush=True)
        for key in ("native", "raster"):
            rows = traced["journal"]
            idx = next(i for i, r in enumerate(rows) if r[5] == "leave" and r[7] == [key])
            original = rows[idx]
            for field, value in [(5, "enter"), (6, None), (6, 0), (1, 0), (1, None)]:
                rows[idx] = original.copy()
                rows[idx][field] = value
                with self.assertRaises((ValueError, TypeError)):
                    decode(BASE, traced, samples, 1)
            rows[idx] = original
        with self.assertRaises(ValueError):
            decode(BASE, dict(traced, overflow=True), samples, 1)
        with self.assertRaises(ValueError):
            decode(BASE, dict(traced, count=500001), samples, 1)

    def live_native_work(self):
        trace = self.launch("on")
        samples = [s["elapsed_ns"]//1000 for s in trace["steps"] if s["elapsed_ns"] is not None]
        base = decode(BASE, trace, samples, 1)
        original = timeline(BASE, trace["journal"], count=trace["count"], lost=0, samples_us=samples, missed=1)
        self.assertEqual(base["tape"], original["tape"])
        record = trace["steps"][0]
        for lane in range(2):
            v = record["native"][lane]
            self.assertEqual([v[j] for j in (0, 3, 21, 22, 18, 26, 27)], [36, 1, 17, 18, 1, 35, 1])
            for seq, k in [(record["details"][lane], j) for j in range(12, 17)] + [(record["submissions"], lane)]:
                seq[k] ^= 1
                changed = decode(BASE, trace, samples, 1)
                seq[k] ^= 1
                self.assertEqual(changed["tape"], base["tape"])
                self.assertEqual(matches([base, changed])["excluded"]["work"], [0])
            for field in ("mono", "subpixel", "emoji", "glyph", "origin", "bounds", "mask", "clip", "miss"):
                with self.subTest(lane=lane, field=field):
                    variant = self.launch("on", f"{lane}{field}")
                    first = variant["steps"][0]
                    self.assertEqual(first["native"], record["native"])
                    self.assertEqual(first["details"], record["details"])
                    self.assertEqual(first["submissions"][1-lane], record["submissions"][1-lane])
                    self.assertNotEqual(first["submissions"][lane], record["submissions"][lane])
                    changed = decode(BASE, variant, samples, 1)
                    self.assertEqual(changed["tape"], base["tape"])
                    self.assertEqual(matches([base, changed])["excluded"], {"miss": [7], "work": [0]})
        print("live_native_work body/gutter mono subpixel emoji glyph origin bounds mask clip miss "
              "equal counts, excluded work=[0], tape unchanged", flush=True)
        def archived(reused):
            result = deepcopy(record)
            for v, d in zip(result["native"], result["details"]):
                v[0], v[15], v[21], v[22] = 38-reused, 38, 0, 28-reused
                v[3] = v[6] = v[12] = d[0] = d[9] = 10
                d[3] = 10+d[6]
            return work(result, 38, reused, True)
        self.assertEqual(archived(0), archived(28))
        print("live_native_work body/gutter requests=38/10 borrowed=0/28 misses=10/10", flush=True)
        with self.assertRaises(ValueError):
            patch.bridge(self.root / "native.rs")
        # T126 generated app sites after T184. Each must still be unique.
        app = self.root / "trace.rs"
        source = """native: gpui_kit::native::Counts,
            "native": self.native,
            gpui_kit::native::begin(cpu);
            if self.enabled { gpui_kit::native::finish(); }
            let (cpu, native) = if self.enabled {
                (cpu().checked_sub(self.start).unwrap(), gpui_kit::native::finish())
            } else { (0, Default::default()) };
            let index = self.records.len();
            work, cpu, native,"""
        app.write_text(source)
        patch.app_hooks(app)
        self.assertIn("begin_live(cpu, storm_editor::live::native_phase)", app.read_text())
        self.assertEqual(app.read_text().count("finish_live()"), 2)
        for bad in [source*2, source.replace("begin(cpu)", "begin(other)")]:
            app.write_text(bad)
            with self.assertRaises(ValueError):
                patch.app_hooks(app)
        good = "test live_native_delivery ... ok\n"
        patch.require_pass(good)
        for bad in ["", good*2, good.replace("ok", "ignored")]:
            with self.assertRaises(ValueError):
                patch.require_pass(bad)
        path = self.root / "paint.rs"
        excerpt = (HERE / "native_paint.rs").read_text()
        self.assertEqual((self.root / "native_paint.rs").read_text().count("crate::native::submission("), 7)
        for bad in (excerpt*2, excerpt.replace("kept", "other")):
            path.write_text(bad)
            with self.assertRaises(ValueError):
                patch.sprites(path)


if __name__ == "__main__":
    result = unittest.TextTestRunner(verbosity=2).run(unittest.TestSuite(
        Native(name) for name in ("live_native_costs", "live_native_work")))
    sys.exit(not result.wasSuccessful())

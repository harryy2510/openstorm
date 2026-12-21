"""Offline patch controls and actual Rust helper output. No checkout or network."""
from copy import deepcopy
from dataclasses import replace
import json
import os
from pathlib import Path
import subprocess
import sys
import unittest

sys.path.insert(0, str(Path(__file__).parent))
import mount
from test_timeline import BASE
from timeline import timeline

BINARY = sys.argv.pop(1)
# B editor.rs:1524-1563, P/M with T121 editor.rs:1498-1533.
WORK = """let work = cx.background_executor().spawn(async move { job.run() });
        #[cfg(feature = "scroll-work")]
        if let Some(probe) = &self.work {
            probe.job(false);
        }
        self.highlight_task = Some(cx.spawn(async move |this, cx| {
            let output = work.await;
            this.update(cx, |editor, cx| editor.finish_highlight(output, cx))
                .ok();
        }));"""
ACCEPT = """#[cfg(feature = "scroll-work")]
        if let Some(probe) = &self.work
            && self
                .highlighter
                .as_ref()
                .is_some_and(|h| h.accepts(&output))
        {
            probe.job(true);
        }
        let changed = self
            .highlighter
            .as_mut()
            .is_some_and(|highlighter| highlighter.finish(output));
        self.sync_highlights(cx);
        if changed {
            cx.notify();
        }
    }"""
# perf.rs:367-395,439-450
DRIVER = """fn painted(&mut self, painted: Painted) {
            self.highlighted = true;
            let elapsed = start.elapsed();
            #[cfg(feature = "scroll-work")]
            if let Some(trace) = &mut self.trace {
                trace.finish(Some(elapsed));
            }
            let us = u64::try_from(elapsed.as_micros()).unwrap_or(u64::MAX);
            self.missed += 1;
        Step::Scroll => {
            let start = Instant::now();
            std::thread::sleep(injected_delay());
            let moved = editor.update(cx, |editor, cx| {
                editor.scroll_by(delta, cx);"""


class Mount(unittest.TestCase):
    def live_mount_sites(self):
        for side in mount.PINS:
            b = side == "B"
            code = WORK + ACCEPT.replace("            cx.notify();",
                (mount.CLEAR if b else "") + "            cx.notify();")
            patched = mount.delivery(code, b)
            self.assertIn(mount.RECEIPT, patched)
            self.assertNotIn("release_gap", patched)
            points = ["job.live_ticket()", "t.start()", "job.run()", "output.live_finish(t)",
                      "work.await", "editor.finish_highlight(output, cx)", "output.live_receive()",
                      "highlighter.finish(output)", "live::resync(", "|| self.sync_highlights(cx)",
                      "cx.notify();", "live::invalidated(true)"]
            self.assertEqual(list(map(patched.index, points)), sorted(map(patched.index, points)))
            for old, new in [("job.run()", "job.run();"), ("work.await;", "work.await; delay();"),
                             ("let output = work.await;", "delay(); let output = work.await;"),
                             ("self.sync_highlights(cx);", ""), ("cx.notify();", "cx.refresh();")]:
                with self.assertRaises(ValueError):
                    mount.delivery(code.replace(old, new), b)
            for bad in [patched, code + WORK]:
                with self.assertRaises(ValueError):
                    mount.delivery(bad, b)
        patched = mount.driver(DRIVER)
        self.assertIn("let start = Instant::now();\n            if live::installed() { live::dispatch(start);", patched)
        self.assertIn("let elapsed = stop.checked_duration_since(start).unwrap()", patched)
        self.assertIn("live::painted(Some(stop))", patched)
        self.assertEqual(patched.count("as_micros()"), 1)
        for bad in [DRIVER * 2, DRIVER.replace("start.elapsed()", "other.elapsed()"),
                    DRIVER.replace("let start =", "delay(); let start =")]:
            with self.assertRaises(ValueError):
                mount.driver(bad)
        switch = "let previous = previous.filter(|old| reusable && old.style == style);"
        self.assertIn(".filter(|old| crate::scroll_work::select(&old.visible, &visible))",
                      mount.viewport(switch, True))
        for bad in [switch * 2, switch.replace("reusable", "true"), ""]:
            with self.assertRaises(ValueError):
                mount.viewport(bad, True)
        with self.assertRaises(ValueError):
            mount.viewport(switch, False)
        self.assertIn("trace.ink.take()", mount.observer())
        good = "test editor::scroll_work_tests::live_mount_delivery ... ok\n"
        mount.require_pass(good)
        for bad in ["", good * 2, good.replace("ok", "ignored")]:
            with self.assertRaises(ValueError):
                mount.require_pass(bad)

    def check_delivery(self, projection, order):
        delivery = [("cancel", 4), ("receive", 4), ("decision", 4),
                    ("request", 5), ("invalidate", 4)]
        preparation = [("enter", "preparation"), ("leave", "preparation")]
        sequence = [(kind, args[0]) for step, stage, kind, args in projection
                    if step == 502 and stage == "prepaint" and args and args != ["sync"]]
        self.assertEqual(sequence, delivery + preparation if order == "early"
                         else preparation + delivery)

    def live_mount_events(self):
        from itertools import product
        early = {}
        for order, path in product(["early", "late"], ["R", "U"]):
            projections = []
            for mode in ["on", "off"]:
                output = subprocess.check_output([BINARY, mode, order, path], timeout=60,
                                                 env=dict(os.environ, REUSE_PATH=path))
                *rows, (count, samples) = map(json.loads, output.splitlines())
                def decode(events, lost=0, raw=samples):
                    return timeline(replace(BASE, mode=mode, side=path, source=mount.PINS["B"]), events, count=count, lost=lost,
                                    samples_us=raw, missed=2)
                data = decode(rows)
                self.assertEqual([j.get("outcome") for j in data["jobs"]],
                                 ["accepted", "accepted", "cancelled", "stale", "accepted", None])
                self.assertEqual(data["pending"]["id"], 6)
                self.assertEqual(next(r[7][4] for r in rows if r[5] == "painted"),
                                 26 if path == "R" else 0)
                self.assertEqual(data["jobs"][1]["boundary"], (501, "gap"))
                self.assertEqual(data["jobs"][4]["boundary"], (1000, "prepaint"))
                self.assertEqual(data["frames"], [None if i in (7, 8) else 1999 + i % 3
                                                  for i in range(1, 1001)])
                self.assertEqual([r[7][0] for r in rows if r[5] == "initial"], [1])
                self.assertEqual([r[7][0] for r in rows if r[5] == "painted"][-2:], [2, 5])
                self.assertEqual([(r[3], r[4]) for r in rows if r[5] == "miss"],
                                 [(7, "dispatch"), (8, "prepaint")])
                self.check_delivery(data["projection"], order)
                paints = [e for e in data["projection"] if e[2] == "painted"]
                if order == "early":
                    early[path, mode] = data["tape"], data["identities"], paints
                else:
                    tape, identities, first_paints = early[path, mode]
                    self.assertNotEqual(tape, data["tape"])
                    self.assertEqual([i for i, pair in enumerate(zip(identities, data["identities"]), 1)
                                      if pair[0] != pair[1]], [502])
                    self.assertEqual(first_paints, paints)
                    # Reproduce the old early control. Only cancellation moved.
                    shifted = list(data["projection"])
                    cancel = shifted.index([502, "prepaint", "cancel", [4]])
                    prepare = shifted.index([502, "prepaint", "enter", ["preparation"]])
                    shifted.insert(prepare, shifted.pop(cancel))
                    with self.assertRaises(AssertionError):
                        self.check_delivery(shifted, "early")
                projections.append([(r[3:6], r[7]) for r in rows if r[7] != ["sync"]])
                for step, kind, value in [(1000, "painted", 5), (1001, "painted", 2),
                                          (1000, "receive", 6)]:
                    bad = deepcopy(rows)
                    next(r for r in bad if r[3] == step and r[5] == kind)[7][0] = value
                    with self.assertRaises(ValueError):
                        decode(bad)
                with self.assertRaises(ValueError):
                    decode(rows, lost=1)
                with self.assertRaises(ValueError):
                    decode(rows, raw=[samples[0]+1, *samples[1:]])
                if mode == "off":
                    self.assertFalse(data["costs"])
                    self.assertTrue(all(r[6] is None for r in rows))
                    self.assertTrue(all(r[2] == 0 for r in rows if r[5] not in ("dispatch", "painted")))
                    rows[0][6] = 0
                    with self.assertRaises(ValueError):
                        decode(rows)
            self.assertEqual(*projections)


if __name__ == "__main__":
    result = unittest.TextTestRunner(verbosity=2).run(unittest.TestSuite(
        Mount(name) for name in ("live_mount_sites", "live_mount_events")))
    sys.exit(not result.wasSuccessful())

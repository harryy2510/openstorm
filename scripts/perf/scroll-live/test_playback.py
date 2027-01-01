"""Actions controls. Compile the exact foreground helpers in a private directory."""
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
import mount
import playback
from tape import prepare
from test_timeline import BASE
from timeline import timeline

BINARY = sys.argv.pop(1)
HERE = mount.HERE

# B editor.rs:2953-2968. P/M have the same calls after the T121 transplant.
CANVAS = """if editor.scroll_control { live::prepaint(); }
                            editor.update_bounds(bounds, cx);
                            editor.sync_brackets(false, cx);
                            editor.sync_fold(cx);
                            editor.sync_highlights(cx);
                            let layout = editor.layout();
                            editor.frame(bounds.origin, appearance, focused, window)"""
MAIN = """for key in ["REPLAY_FILE", "OPENSTORM_PERF_DELAY_US"] { assert!(std::env::var_os(key).is_none()); }
        storm_editor::live::install(on, on.then(Instant::now), || Some(Instant::now()), cpu);
    }
    let app = gpui_kit::application();"""
STEP = """let next = driver.borrow_mut().next();
    match next {"""


def build(root):
    (root / "live").mkdir()
    for path in ("recorder.rs", "tape.rs", "playback_output.rs", "live/playback.rs"):
        (root / path).write_text((HERE / Path(path).name).read_text())
    (root / "theme.rs").write_text((HERE.parents[2] / "crates/storm-syntax/src/theme.rs").read_text())
    (root / "live.rs").write_text(playback.live((HERE / "live.rs").read_text()))
    (root / "control.rs").write_text(mount.once((HERE / "playback_controls.rs").read_text(),
                                               "SUPPRESS", playback.SUPPRESS))
    subprocess.run(["rustc", "--edition=2024", "control.rs"], cwd=root, check=True)


class Playback(unittest.TestCase):
    def live_playback_sites(self):
        # T184's independently pinned worker and acceptance excerpts.
        sys.argv.insert(1, BINARY)
        from test_mount import WORK, ACCEPT, DRIVER
        for side in mount.PINS:
            b = side == "B"
            code = WORK + ACCEPT.replace("            cx.notify();",
                (mount.CLEAR if b else "") + "            cx.notify();")
            text = mount.delivery(code, b) + CANVAS
            patched = playback.editor(text)
            self.assertIn(mount.RECEIPT, patched)
            self.assertEqual(patched.count("editor.playback_delivery(cx)"), 3)
            points = ["job.live_ticket()", playback.SUPPRESS, "cx.background_executor()",
                      "job.run()", "work.await", "output.live_receive()", "highlighter.finish(output)",
                      "live::resync(", "cx.notify();", "live::prepaint()", "editor.sync_fold(cx)",
                      "editor.sync_highlights(cx)", "let frame = editor.frame("]
            self.assertEqual(list(map(patched.index, points)), sorted(map(patched.index, points)))
            for part in patched.split("live::prepaint();")[1].split("editor.frame("):
                self.assertIn("editor.playback_delivery(cx)", part)
            self.assertIn("editor.sync_highlights(cx);\n                            editor.playback_delivery(cx);", patched)
            self.assertIn("self.finish_highlight(output, cx);", patched)
            self.assertNotIn(".await", patched.split("pub fn playback_delivery")[1])
            for hook in [playback.TICKET, playback.SYNC, playback.FRAME, "live::prepaint();"]:
                for bad in [text.replace(hook, ""), text + text]:
                    with self.assertRaises(ValueError):
                        playback.editor(bad)
        driver = playback.driver(mount.driver(STEP + DRIVER))
        self.assertEqual(driver.count("live::dispatch(start)"), 1)
        self.assertEqual(driver.count("editor.playback_delivery(cx)"), 3)
        patched = playback.main(MAIN)
        self.assertLess(patched.index("playback::preload"), patched.index("live::install"))
        self.assertLess(patched.index("live::install"), patched.index("gpui_kit::application"))
        for bad in [MAIN * 2, MAIN.replace(playback.PLATFORM, ""), playback.PLATFORM + MAIN.split(playback.PLATFORM)[0]]:
            with self.assertRaises(ValueError):
                playback.main(bad)
        good = "test editor::scroll_work_tests::live_playback_delivery ... ok\n"
        playback.require_pass(good)
        for bad in ["", good * 2, good.replace("ok", "ignored")]:
            with self.assertRaises(ValueError):
                playback.require_pass(bad)

    def live_playback_events(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            build(root)
            for mode in ("on", "off"):
                for order in ("early", "late"):
                    raw = subprocess.check_output([BINARY, mode, order, "R"], timeout=60,
                                                  env=dict(os.environ, REUSE_PATH="R"))
                    *rows, (count, samples) = map(json.loads, raw.splitlines())
                    binding = replace(BASE, mode=mode, source=mount.PINS["B"], side="R")
                    meta = dict(count=count, lost=0, samples_us=samples, missed=2)
                    live = timeline(binding, rows, **meta)
                    tape = prepare(binding, live, rows, **meta)
                    path = root / "input"
                    path.write_bytes(tape.wire)
                    def run(fault, when=order, wire=tape.wire):
                        return subprocess.run([root / "control", mode, fault, when],
                            input=wire, capture_output=True, timeout=30,
                            env=dict(os.environ, REPLAY_FILE=str(path), REPLAY_SIZE=str(binding.size),
                                     REPLAY_IDENTITY=tape.identity.decode()))
                    result = run("none")
                    self.assertEqual(result.returncode, 0, result.stderr)
                    *events, (n, us) = map(json.loads, result.stdout.splitlines())
                    data = timeline(binding, events, count=n, lost=0, samples_us=us, missed=2, replay=live)
                    self.assertEqual(data["projection"], live["projection"])
                    self.assertEqual(data["pending"]["id"], 6)
                    self.assertEqual([j.get("outcome") for j in data["jobs"]],
                        ["accepted", "accepted", "cancelled", "stale", "accepted", None])
                    self.assertEqual([j["boundary"] for j in data["jobs"][:-1]],
                        [(0, "initial"), (501, "gap"), (501, "gap"), (502, "prepaint"), (1000, "prepaint")])
                    self.assertEqual([e[7][0] for e in events if e[5] == "painted"][-2:], [2, 5])
                    self.assertEqual(sum(e[5] == "dispatch" for e in events), 1001)
                    self.assertNotEqual(run("none", "late" if order == "early" else "early").returncode, 0)
                    for fault in ("duplicate", "omit", "request", "cross", "shift", "unconsumed", "extra"):
                        self.assertNotEqual(run(fault).returncode, 0, fault)
                    # Exercise the cursor even with agreeing streams. Change
                    # only job 5's receipt stage to an impossible paint receipt.
                    receipt = pack("<HBBQQ", 1000, 3, 2, 5, 2)
                    self.assertEqual(tape.wire.count(receipt), 1)
                    bad = tape.wire.replace(receipt, pack("<HBBQQ", 1000, 4, 2, 5, 2))
                    path.write_bytes(bad)
                    self.assertIn(b"unrepresentable receipt", run("none", wire=bad).stderr)
                    print("live_playback_events", mode, order, data["tape"][:12],
                          "gap=501 stale=4 sources=2,5 pending=6", flush=True)


if __name__ == "__main__":
    result = unittest.TextTestRunner(verbosity=2).run(unittest.TestSuite(
        Playback(name) for name in ("live_playback_events", "live_playback_sites")))
    sys.exit(not result.wasSuccessful())

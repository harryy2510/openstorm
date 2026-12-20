"""Offline agent-scripts controls for the exact injected clock helpers."""
import json
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
import observer as v
from pairs import IDS, body


def emit(root):
    total = 3001 * 2501
    log = ("find_worker elapsed_us=40005 thread_cpu_us=31000 process_cpu_us=35500 "
           "index_jobs=0 index_overlap_us=0 git_jobs=0 git_overlap_us=0\n"
           "find_stages first_hit_us=40000 visited=2501 searched=2501 skipped=0 bytes_read=114494 "
           f"metadata_us={total//1000} open_read_us={3*total//1000} slice_match_us=18 "
           "streams=0 mixed_stream_us=0\nfind_io first_hit_us=40000" + "".join(
           f" {op}_count=2501 {op}_total_us={total//1000} {op}_max_us=3 {op}_first_max_visit=1"
           for op in v.OPS) + "\n")
    (root/"input").write_text(" ".join(map(str, IDS))+"\n"+log)
    cancel = (v.HERE.parents[2]/"crates/storm-search/src/cancel.rs").read_text()
    (root/"observer.rs").write_text(v.observer(test=True) + "\nmod cancel {\n" + cancel + "}\n")
    finish = (v.HERE/"finish.rs").read_text()
    (root/"finish_block.rs").write_text("{\n" + finish + "}\n")
    subprocess.run(["rustc", "--edition=2024", "--test", "observer.rs"], cwd=root, check=True)
    with subprocess.Popen([root/"observer"], cwd=root) as process:
        if process.wait():
            raise subprocess.CalledProcessError(process.returncode, process.args)
    return process.pid, log, total


class Controls(unittest.TestCase):
    def test_isolated_visit_patch(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            for name in ("Cargo.lock", "crates/storm-search/Cargo.toml",
                         "crates/storm-search/src/lib.rs", "crates/storm-search/src/find.rs",
                         "crates/storm-app/src/perf/search.rs"):
                (root/name).parent.mkdir(exist_ok=True, parents=True)
                shutil.copyfile(v.HERE.parents[2]/name, root/name)
            app_path = root/"crates/storm-app/src/perf/search.rs"
            original = app_path.read_text()
            v.patch(root)
            observer = (root/"crates/storm-open-clock/src/lib.rs").read_text()
            self.assertNotIn("historic", observer)
            self.assertIn("libc::proc_pidinfo", observer)
            engine = (root/"crates/storm-search/src/find.rs").read_text()
            for call in ("fs::metadata(&path)", "fs::File::open(&path)", "storm_open_clock::metadata(",
                         "storm_open_clock::open(", "storm_open_clock::read(1,", "storm_open_clock::read(2,"):
                self.assertEqual(engine.count(call), 1)
            self.assertEqual(engine.count("storm_open_clock::outer("), 4)
            app = (root/"crates/storm-app/src/perf/search.rs").read_text()
            self.assertEqual(app.count("eprintln!"), original.count("eprintln!"))
            marks = ["if session == Session::FindInFiles {", "ISOLATED_TICKET", "ISOLATED_MODE",
                     "ISOLATED_SIDECAR", 'isolated::prepare(mode == "on")',
                     "worker::measure(|| first_text_hit(&root, &files, delay))", "log(record.clone());",
                     "let sample = result?;", "files.iter().take(2501)", "sample.log(|line|",
                     "isolated::finish(", "Ok(vec![time])", "first = Some(micros(start));",
                     "cancel.cancel();", "isolated::hit(", "callback = Some(Instant::now())",
                     "isolated::returned("]
            app = app[app.index("async fn measure("):app.index("#[cfg(test)]")]
            for mark in marks:
                self.assertEqual(app.count(mark), 1, mark)
            positions = [app.index(mark) for mark in marks]
            self.assertEqual(positions, sorted(positions))
            self.assertNotIn("eprintln!", observer)
            self.assertIn("assert_eq!((h.line, h.column, h.highlight.clone()), (1, 14, 13..24))", app)

    def test_isolated_visit_patch_sites(self):
        for anchor in ("|| fs::metadata(&path),", "sample.log(&mut log);"):
            for copies in (0, 2):
                with tempfile.TemporaryDirectory() as tmp:
                    root = Path(tmp)
                    for name in ("Cargo.lock", "crates/storm-search/Cargo.toml",
                                 "crates/storm-search/src/lib.rs", "crates/storm-search/src/find.rs",
                                 "crates/storm-app/src/perf/search.rs"):
                        (root/name).parent.mkdir(exist_ok=True, parents=True)
                        text = (v.HERE.parents[2]/name).read_text()
                        (root/name).write_text(text.replace(anchor, anchor * copies))
                    with self.assertRaises(ValueError):
                        v.patch(root)

    def test_isolated_visit_records(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp).resolve()
            pid, log, total = emit(root)
            self.assertLess(len(log.encode()), 65536)
            for enabled, mode in enumerate(("off", "on")):
                raw = (root/mode).read_bytes()
                self.assertLessEqual(len(raw), 4 << 20)
                header, ids, rows, copied = raw.split(b"\n", 3)
                self.assertEqual(copied, log.encode())
                self.assertEqual(json.loads(header), [
                    7, enabled, pid, enabled, 1, 1000, 0, 10250, 1,
                    1, 0, 1, 40000, 42, total, total, total, total, 3 * total])
                self.assertEqual(json.loads(ids), IDS)
                rows = json.loads(rows)
                self.assertEqual(len(rows), enabled * 10004)
                for k, row in enumerate(rows):
                    i, j = divmod(k, 4)
                    n = len(body(IDS[i]))
                    op = (3, 0, 1, 2)[j]
                    cpu = 100_000_000 + k * 1000
                    self.assertEqual(row, [
                        i + 1, IDS[i], op, (0, 0, n+1, 1)[j], (n, 0, n, 0)[j], 0,
                        op, cpu, 2 * cpu, 0, cpu + 1000, 2 * cpu + 2000, 0, 3001,
                        3500 if k else 0])


if __name__ == "__main__":
    unittest.main()

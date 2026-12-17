"""Pin exact visit identities before building the isolated diagnostic."""
import json
import os
from pathlib import Path
import shutil
import zipfile

out = Path("evidence")
meta = json.loads((out / "artifact.json").read_text())
assert meta["id"] == 17082087211 and meta["digest"] == "sha256:" + os.environ["DIGEST"]
assert meta["workflow_run"]["id"] == 49975855103
assert meta["workflow_run"]["head_sha"] == "40e8300b3d7469cc1d1d7b17f6461f4229f38d25"
with zipfile.ZipFile("blocks.zip") as z:
    paths = json.loads(z.read("ordered_paths.json"))
    rows = [json.loads(line) for line in z.read("samples.jsonl").splitlines()]
    assert len(paths) == len(set(paths)) == 2501 and len(rows) == 32
    for i, row in enumerate(rows):
        assert (row["pair"], row["position"]) == divmod(i, 2)
        assert row["revision"] == os.environ[{"base": "A", "patch": "B"}[row["side"]]]
        raw = z.read(f"slot-{i:02}/pr/find-in-files-0.log").decode().splitlines()
        order, = [json.loads(s.removeprefix("t115_order ")) for s in raw if s.startswith("t115_order ")]
        assert order == paths

# Recover the named ranges from the original observations, independent of
# numbering conventions. Keep both the archive index and one-based visits.
targets = []
for k in range(19):
    deltas = []
    for pair in (0, 4, 11, 15):
        sides = {r["side"]: r["blocks"][k] for r in rows if r["pair"] == pair}
        a, b = sides["base"], sides["patch"]
        assert a["first"] == b["first"] == k * 128 + 1
        assert a["last"] == b["last"] == (k + 1) * 128
        deltas.append([b["elapsed_min_ns"] - a["elapsed_max_ns"],
                       b["open_ns"] - a["open_ns"], b["system_ns"] - a["system_ns"]])
    if all(min(d) > 0 for d in deltas):
        targets.append(dict(index=k, first=a["first"], last=a["last"], deltas_ns=deltas,
                            paths=paths[k * 128:(k + 1) * 128]))
assert [t["index"] for t in targets] == [1, 4, 5]
(out / "targets.json").write_text(json.dumps(targets, indent=2))
(out / "paths.txt").write_text("".join(p + "\n" for p in paths))

# Every full block occupies every position once per sweep in both modes.
# Reverse both pair and within-pair order in sweep 2. Zero is ordered.
shifts = [(7 * i) % 19 for i in range(19)]
cycle = [(k, mode) for i, k in enumerate(shifts) for mode in (i % 2, 1 - i % 2)]
plan = cycle + list(reversed(cycle))
(out / "plan.txt").write_text("".join(f"{k} {mode}\n" for k, mode in plan))

root = Path(os.environ["RUNNER_TEMP"]) / "pinned"
here = Path(__file__).parent
clock = root / "crates/visit-clock"
(clock / "src").mkdir(parents=True)
(clock / "Cargo.toml").write_text("""[package]
name = "visit-clock"
version = "0.0.1"
edition = "2024"
publish = false
[dependencies]
libc = "=0.2.191"
""")
shutil.copyfile(here / "clock.rs", clock / "src/lib.rs")
search = root / "crates/storm-search"
(search / "src/bin").mkdir(exist_ok=True)
shutil.copyfile(here / "rotate115.rs", search / "src/bin/rotate115.rs")


def replace(file, anchor, new):
    data = file.read_text()
    assert data.count(anchor) == 1, (file, anchor)
    file.write_text(data.replace(anchor, new))


replace(search / "Cargo.toml", "[dependencies]\n",
        '[dependencies]\nvisit-clock = { path = "../visit-clock" }\n')
anchor = ' "nucleo-matcher",\n "storm-workspace",\n'
replace(root / "Cargo.lock", anchor, anchor + ' "visit-clock",\n')
with (root / "Cargo.lock").open("a") as f:
    f.write("""
[[package]]
name = "visit-clock"
version = "0.0.1"
dependencies = [
 "libc",
]
""")
# Keep the production inner clock and File::open. Read and EOF code stays intact.
replace(search / "src/find.rs", """        let mut file = self.time(open, |s, cost| {
            s.open.record(s.visited, cost);
            s.open_read += cost;
        })?;""", """        let mut file = visit_clock::observe(|| {
            let mut elapsed = Duration::ZERO;
            let file = self.time(open, |s, cost| {
                elapsed = cost;
                s.open.record(s.visited, cost);
                s.open_read += cost;
            });
            (file, elapsed)
        })?;""")

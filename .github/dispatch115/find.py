"""Install disposable visit clocks in B only, using the earlier pinned libc helper."""
from pathlib import Path
import os

here = Path(__file__).parent
prior = Path("prior/.github/rotation115")
root = Path(os.environ["RUNNER_TEMP"]) / "B"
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
read, sep, _ = (prior / "clock.rs").read_text().partition("use std::cell::RefCell;")
assert sep
(clock / "src/lib.rs").write_text(read + (here / "clock.rs").read_text())
search = root / "crates/storm-search"
(search / "src/bin").mkdir(exist_ok=True)
harness = (prior / "rotate115.rs").read_text()
prefix, start, rest = harness.partition("    let plan =")
_, end, tail = rest.partition("        let cancel = Cancel::new();")
assert start and end
harness = prefix + '''
    let stable = files[3000].as_str();
    assert!(!paths.contains(&stable));
    println!("stable {stable}");
    let order = &files;
    // Two mirrored sweeps. In each, every visit sees each order once.
    for (slot, k) in [6, 0, 1, 2, 6, 3, 4, 5, 5, 4, 3, 6, 2, 1, 0, 6].into_iter().enumerate() {
        let mode = usize::from(k != 6);
        visit_clock::prepare(k, root.join(stable));
''' + end + tail
harness = harness.replace("&root, &order,", "&root, order,")
harness = harness.replace('assert_eq!(rows.len(), 2501);', 'assert_eq!(rows.len(), 2501 * mode);')
harness = harness.replace('assert_eq!(rows.iter()', 'if mode == 1 { assert_eq!(rows.iter()')
harness = harness.replace('stages.open.total.as_nanos());','stages.open.total.as_nanos()); }')
(search / "src/bin/adjacent.rs").write_text(harness)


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
original = """self.time(open, |s, cost| {
            s.open.record(s.visited, cost);
            s.open_read += cost;
        })"""
replace(search / "src/find.rs", original, """if visit_clock::enabled() {
            visit_clock::observe(|| {
                let mut elapsed = Duration::ZERO;
                let file = self.time(open, |s, cost| {
                    elapsed = cost;
                    s.open.record(s.visited, cost);
                    s.open_read += cost;
                });
                (file, elapsed)
            })
        } else {
            """ + original + """
        }""")

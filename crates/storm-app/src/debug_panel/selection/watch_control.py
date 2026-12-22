"""Run the same mounted test with the supplying main's watch renderer in CI."""

from pathlib import Path
import subprocess


MAIN = "0a5be550db2d3a8e490009fa9955dc93dbd950d1"
panel = Path("crates/storm-app/src/debug_panel.rs")
test = panel.parent / "debug_panel/selection/watches.rs"


def run(label):
    print(f"Watch renderer: {label}", flush=True)
    result = subprocess.run([
        "cargo", "test", "--locked", "-p", "storm-app", "--lib",
        "debug_watch_readd", "--", "--nocapture",
    ], stdout=subprocess.PIPE, text=True)
    print(result.stdout, flush=True)
    result.check_returncode()
    if result.stdout.count("watch re-added:") != 2 or result.stdout.count("watch reply:") != 2:
        raise RuntimeError("Missing mounted watch observations")


def watch_arm(source):
    start = source.index("Tab::Watches => {", source.index("    fn row("))
    return source[start:source.index("Tab::Stack => {", start)]


def replace_once(source, old, new):
    if source.count(old) != 1:
        raise ValueError(f"Expected one occurrence of {old!r}")
    return source.replace(old, new)


run("candidate")
if subprocess.run(["git", "cat-file", "-e", f"{MAIN}:{panel}"]).returncode:
    subprocess.run(["git", "fetch", "--depth=1", "origin", MAIN], check=True)
original = subprocess.check_output(["git", "show", f"{MAIN}:{panel}"], text=True)
arm = watch_arm(original)
# Only attach the remove selector and wrap the actual final String child.
arm = replace_once(arm, "div().cursor_pointer()",
                   'div().debug_selector(|| format!("remove-watch-{index}")).cursor_pointer()')
arm = replace_once(arm, ".child(value.map_or_else(",
                   ".child(self.watch_paint.child(index, value.map_or_else(")
arm = replace_once(arm, "                    ))\n            }",
                   "                    )))\n            }")
candidate = panel.read_text()
scenario = test.read_text()
try:
    panel.write_text(replace_once(candidate, watch_arm(candidate), arm))
    test.write_text(replace_once(scenario, 'let before_drain = "x";', 'let before_drain = old;'))
    run(MAIN)
finally:
    panel.write_text(candidate)
    test.write_text(scenario)

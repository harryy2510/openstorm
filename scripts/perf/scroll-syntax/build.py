"""Transplant diagnostic hunks only. Never copy a newer editor over a historical one."""
import difflib
from pathlib import Path
import re
import runpy
import subprocess
import sys

HERE = Path(__file__).resolve().parent
NATIVE = HERE.parent / "native-scroll"
OUT = Path("evidence")
HOOK = "6ea4b3538e4041d5409cf198e4e5f64a5b773cfe"
SOURCE = dict(P="ba6a1ebdb4ee1a5004bdf2d34a7d1157adb37705",
              M="34f33c3cb494039d8cb5540dfd20314e9075aac1",
              H="dc070298ef759d744902606b2671004c9004d664")
SECOND = "8ea25515eba037c5b62a54c093777d33589c6206"


def git(*args):
    return subprocess.check_output(["git", *args], text=True)


def parents(actual):
    if actual != [SOURCE["P"], SECOND]:
        raise ValueError("unexpected merge parents")


def edit(path, old, new):
    text = path.read_text()
    if not old or text.count(old) != 1:
        raise ValueError((path.name, old, text.count(old)))
    path.write_text(text.replace(old, new))


def transplant(root):
    for name in ("app/src/perf.rs", "editor/src/editor.rs", "editor/src/highlight.rs",
                 "editor/src/lib.rs", "editor/Cargo.toml"):
        rel = "crates/storm-" + name
        patch = git("diff", "-U5", HOOK + "^", HOOK, "--", rel)
        hunks = re.split(r"^@@ .*?@@.*?\n", patch, flags=re.M)[1:]
        if not hunks:
            raise ValueError(rel)
        for hunk in hunks:
            lines = hunk.splitlines(True)
            edit(root / rel, *("".join(x[1:] for x in lines if x[0] != sign) for sign in "+-"))
    for name in ("app/src/perf/scroll_work.rs", "app/src/scroll_work_main.rs",
                 "editor/src/scroll_work.rs", "editor/src/editor/scroll_work_tests.rs"):
        rel = "crates/storm-" + name
        with (root / rel).open("x") as new:
            new.write(git("show", HOOK + ":" + rel))
        git("-C", str(root), "add", "-N", rel)
    edit(root / "crates/storm-app/Cargo.toml", "[dependencies]", """
[features]
scroll-work = ["storm-editor/scroll-work"]

[[bin]]
name = "openstorm-scroll-work"
path = "src/scroll_work_main.rs"
required-features = ["scroll-work"]

[dependencies]
serde_json = "1.0.157"
""")
    edit(root / "Cargo.lock", ' "rustix",\n "storm-analysis",', ' "rustix",\n "serde_json",\n "storm-analysis",')


def prepare(root, side):
    parents(git("show", "-s", "--format=%P", SOURCE["M"]).split())
    if git("-C", str(root), "rev-parse", "HEAD").strip() != SOURCE[side]:
        raise ValueError("wrong source")
    transplant(root)
    ctx = runpy.run_path(str(NATIVE / "patch.py"))
    # T126 used the ordinary window. Restore T121 before building any target.
    editor, probe, app = (ctx[k] for k in ("editor", "probe", "app"))
    edit(editor, "self.scroll_control = false;", "self.scroll_control = true;")
    from hooks import mount, instrument
    mount(editor, probe, app, SOURCE[side])
    instrument(ctx)
    with (OUT / f"{side}-gpui.patch").open("w") as out:
        for path, old in ctx["original"].items():
            rel = str(path.relative_to(ctx["dest"]))
            out.writelines(difflib.unified_diff(old.splitlines(True), path.read_text().splitlines(True),
                                               "a/" + rel, "b/" + rel))
    (OUT / f"{side}.patch").write_text(git("-C", str(root), "diff"))


if __name__ == "__main__":
    sys.path.insert(0, str(HERE))
    prepare(Path(sys.argv[1]), sys.argv[2])

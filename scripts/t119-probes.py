"""Instrument a disposable source checkout only after its ordinary build."""
from pathlib import Path
from sys import argv

root, side = Path(argv[1]), argv[2]
if side not in ("A", "B"):
    raise ValueError(side)
for item in ("storm-editor/src/scroll_work.rs", "storm-app/src/perf/scroll_work.rs"):
    path = Path("crates") / item
    (root / path).write_bytes(path.read_bytes())

editor = root / "crates/storm-editor/src/editor.rs"
text = editor.read_text()


def replace(original, diagnostic):
    global text
    if text.count(original) != 1:
        raise ValueError(original)
    text = text.replace(original, diagnostic)


# Keep the normal pane for these isolated sessions. Existing controls stay capped.
replace("self.scroll_control = true;",
        'self.scroll_control = std::env::var_os("T119_NATIVE_PANE").is_none();')
replace("let _rows = Probe::time(&self.work, Phase::Rows);", """let _rows = Probe::time(&self.work, Phase::Rows);
        #[cfg(feature = "scroll-work")]
        if let Some(probe) = &self.work {
            probe.canvas(self.bounds.size.width.as_f32(), self.bounds.size.height.as_f32());
        }""")
if side == "B":
    replace("""// A new syntax window can recolor unchanged text.
            self.viewport.take();""", """// Count only a real eviction, separately from acceptance.
            let removed = self.viewport.take().is_some();
            #[cfg(feature = "scroll-work")]
            if removed && let Some(probe) = &self.work {
                probe.evicted();
            }""")
editor.write_text(text)

# Use a private, checksum-pinned copy for trace builds only. Do not write to
# Cargo's shared registry or change dependency resolution for ordinary builds.
import difflib
import hashlib
import json
import os
import tarfile

pin = "1187be100b89c72fde97a3cff45523ea097e8bce74e798d9395f96fdda0ff01c"
home = Path(os.environ.get("CARGO_HOME", Path.home() / ".cargo"))
archive = next(p for p in (home / "registry/cache").glob("*/gpui-pre-0.3.16.crate")
               if hashlib.sha256(p.read_bytes()).hexdigest() == pin)
dest = root.parent / ("gpui-" + side)
with tarfile.open(archive) as tar:
    tar.extractall(dest, filter="data")
gpui = dest / "gpui-pre-0.3.16"
lock = root / "Cargo.lock"
text = lock.read_text()
package = 'name = "gpui-pre"\nversion = "0.3.16"\n'
replace(package + 'source = "registry+https://github.com/rust-lang/crates.io-index"\n'
        + f'checksum = "{pin}"\n', package)
lock.write_text(text)
with (root / "Cargo.toml").open("a") as manifest:
    manifest.write('\n[patch.crates-io]\ngpui-pre = { path = ' + json.dumps(str(gpui)) + ' }\n')

def save_patch(file, before, after):
    file.write_text(after)
    with (Path("evidence") / f"{side}-gpui.patch").open("a") as out:
        name = str(file.relative_to(gpui))
        out.writelines(difflib.unified_diff(before.splitlines(True), after.splitlines(True),
                                           "a/" + name, "b/" + name))

file = gpui / "src/text_system/line_layout.rs"
before = text = file.read_text()
call = """let mut layout = self
                .platform_text_system
                .layout_line(&text, font_size, runs);"""
replace(call, call + """
            T119_LINES.with(|c| {
                let [n, bytes, runs, glyphs] = c.get();
                c.set([n + 1, bytes + text.len(), runs + layout.runs.len(),
                       glyphs + layout.runs.iter().map(|r| r.glyphs.len()).sum::<usize>()]);
            });""")
text += """
std::thread_local! {
    static T119_LINES: std::cell::Cell<[usize; 4]> = const { std::cell::Cell::new([0; 4]) };
    pub(crate) static T119_SCENE: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Current thread's native layout misses, UTF-8 bytes, shaped runs, glyphs and
/// scene insertions accepted after clipping.
pub fn t119_work() -> [usize; 5] {
    let [n, bytes, runs, glyphs] = T119_LINES.get();
    [n, bytes, runs, glyphs, T119_SCENE.get()]
}
"""
save_patch(file, before, text)
file = gpui / "src/scene.rs"
before = text = file.read_text()
accepted = """self.paint_operations
            .push(PaintOperation::Primitive(primitive));
        true"""
replace(accepted, "crate::T119_SCENE.set(crate::T119_SCENE.get() + 1);\n        " + accepted)
save_patch(file, before, text)

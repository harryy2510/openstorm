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

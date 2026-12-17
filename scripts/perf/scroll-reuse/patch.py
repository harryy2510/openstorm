"""Extend T126 in temporary A and B only. Its exact-site edits fail closed."""
from pathlib import Path
import runpy
import subprocess
import sys

here = Path(__file__).parent
native = runpy.run_path(str(here.parent / "native-scroll/patch.py"))
edit, editor, app, probe = (native[k] for k in ("edit", "editor", "app", "probe"))
revision = subprocess.check_output(["git", "-C", sys.argv[1], "rev-parse", "HEAD"], text=True).strip()
edit(editor, "self.scroll_control = false;", "self.scroll_control = true;")
edit(editor, "                            editor.update_bounds(bounds, cx);", """                            editor.update_bounds(bounds, cx);
                            if editor.scroll_control {
                                let v = editor.layout().visible_lines();
                                crate::scroll_work::mounted([
                                    bounds.origin.x.as_f32(), bounds.origin.y.as_f32(),
                                    bounds.size.width.as_f32(), bounds.size.height.as_f32(),
                                    window.scale_factor(), v.start as f32, v.end as f32,
                                ]);
                            }""")
with probe.open("a") as out:
    print((here / "mounted.rs").read_text(), file=out)
if sys.argv[2] == "B":
    edit(editor, "let previous = previous.filter(|old| reusable && old.style == style);",
         """let previous = previous.filter(|old| reusable && old.style == style)
            .filter(|old| crate::scroll_work::select(&old.visible, &visible));""")
    edit(editor, "mod tests {", "mod tests {\n" + (here / "switch.rs").read_text())

# Fingerprint each actual palette in display order, including paints in the gap.
edit(probe, "pub struct Work {", """pub struct Work {
    pub events: [Vec<bool>; 2],
    pub palettes: [Vec<u64>; 2],""")
edit(probe, "state.work.jobs[", "state.work.events[1].push(delivery); state.work.jobs[")
edit(probe, "state.work.gap[", "state.work.events[0].push(delivery); state.work.gap[")
edit(probe, "for (i, colors) in rows {", """
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        for (i, colors) in rows {
            (i, colors.len()).hash(&mut h);
            for (len, c) in colors {
                (len, [c.h, c.s, c.l, c.a].map(f32::to_bits)).hash(&mut h);
            }""")
edit(probe, "s.colors.insert(i, retained);\n        }",
     "s.colors.insert(i, retained);\n        }\n        s.work.palettes[slot].push(h.finish());")
edit(app, "    work: Work,", "    work: Work,\n    actual: Vec<[f32; 7]>,")
edit(app, "            work, cpu, native,", """            work, cpu, native,
            actual: storm_editor::scroll_work::samples(),""")
edit(app, '"index": self.index,', '''"index": self.index, "actual": self.actual,
            "events": w.events, "palettes": w.palettes,''')
edit(app, "    start: u64,", "    start: u64,\n    initial: Vec<[f32; 7]>,")
edit(app, "overflow: false, start: 0,", "overflow: false, start: 0, initial: Vec::new(),")
edit(app, "self.pending = Some((before, 0..0));", """if self.records.is_empty() {
            self.initial = storm_editor::scroll_work::samples();
        }
        self.pending = Some((before, 0..0));""")
edit(app, "        cx.background_executor()", f"""
        let initial = self.initial;
        let terminal = storm_editor::scroll_work::samples();
        let selection = storm_editor::scroll_work::selection();
        let source = "{revision}";
        cx.background_executor()""")
edit(app, '"enabled": enabled,', '''"enabled": enabled, "source": source, "selection": selection,
                    "initial": initial, "terminal": terminal,
                    "slot": std::env::var("REUSE_SLOT").unwrap(), "pid": std::process::id(),''')

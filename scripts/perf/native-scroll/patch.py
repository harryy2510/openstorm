"""Patch only the two checksum-pinned crates and disposable historical worktree."""
import difflib
import hashlib
import json
import os
from pathlib import Path
import sys
import tarfile

here = Path(__file__).parent
root, side = Path(sys.argv[1]), sys.argv[2]
evidence = Path("evidence")
home = Path(os.environ.get("CARGO_HOME", Path.home() / ".cargo"))
pins = {"gpui-pre": "1187be100b89c72fde97a3cff45523ea097e8bce74e798d9395f96fdda0ff01c",
        "gpui-pre-apple": "6e1d3d68f8d9ce1558d054012c8585c586a210e27d8b2049fccdcc821cf9db5a"}
dest = root.parent / ("gpui-" + side)


def edit(file, old, new, n=1):
    before = file.read_text()
    if before.count(old) != n:
        raise ValueError((file.name, old, before.count(old)))
    after = before.replace(old, new)
    file.write_text(after)


with (root / "Cargo.toml").open("a") as out:
    print("\n[patch.crates-io]", file=out)
    for name, pin in pins.items():
        package = name + "-0.3.16"
        archive = next(p for p in (home / "registry/cache").glob("*/" + package + ".crate")
                       if hashlib.sha256(p.read_bytes()).hexdigest() == pin)
        with tarfile.open(archive) as tar:
            tar.extractall(dest, filter="data")
        key = f'name = "{name}"\nversion = "0.3.16"\n'
        edit(root / "Cargo.lock", key + 'source = "registry+https://github.com/rust-lang/crates.io-index"\n'
             + f'checksum = "{pin}"\n', key)
        print(name + " = { path = " + json.dumps("../" + dest.name + "/" + package) + " }", file=out)
(evidence / "pins.json").write_text(json.dumps(pins))
gpui = dest / "gpui-pre-0.3.16/src"
apple = dest / "gpui-pre-apple-0.3.16/src/text_system.rs"
layout, window = gpui / "text_system/line_layout.rs", gpui / "window.rs"
files = [gpui / "gpui.rs", layout, window, gpui / "scene.rs", apple]
original = {f: f.read_text() for f in files}
with files[0].open("a") as f:
    print("\n#[allow(missing_docs)] pub mod native {", (here / "counters.rs").read_text(), "}", file=f)
edit(layout, "if let Some(layout) = state.current_frame.lines.get(key) {",
     "if let Some(layout) = state.current_frame.lines.get(key) { crate::native::count(21, 1);")
edit(layout, "if let Some((key, layout)) = previous_frame.lines.remove_entry(key) {",
     "if let Some((key, layout)) = previous_frame.lines.remove_entry(key) { crate::native::count(22, 1);")
call = """let mut layout = self
                .platform_text_system
                .layout_line(&text, font_size, runs);"""
edit(layout, call, "let platform = crate::native::start(1);\n" + call + """
            drop(platform);
            crate::native::count(29, text.len() as u64);
            crate::native::count(30, layout.runs.len() as u64);
            crate::native::count(31, layout.runs.iter().map(|r| r.glyphs.len() as u64).sum());""")
for anchor, code in [
    ("// Construct the attributed string, converting UTF8 ranges to UTF16 ranges.",
     "let _inner = gpui::native::start(2);"),
    ("let space = CTLine::new_with_attributed_string(", "let tab = gpui::native::start(3);"),
    ("let tab_stops = CFArray::<CFType>::from_CFTypes(&[]);", "drop(tab);"),
    ("let line = CTLine::new_with_attributed_string(string.as_concrete_TypeRef());\n        let glyph_runs = line.glyph_runs();",
     "let native = gpui::native::start(4);"),
    ("let typographic_bounds = line.get_typographic_bounds();", "drop(native);"),
]:
    edit(apple, anchor, code + "\n" + anchor)
edit(gpui / "scene.rs", "fn try_insert_primitive(&mut self,", "pub(crate) fn try_insert_primitive(&mut self,")
edit(window, "let raster_bounds = self.text_system().raster_bounds(&params)?;", """
        crate::native::count(23 + usize::from(params.is_emoji), 1);
        let raster_bounds = self.text_system().raster_bounds(&params)
            .inspect_err(|_| crate::native::count(28, 1))?;
        if raster_bounds.is_zero() { crate::native::count(25, 1); }""", 2)
raster = "let (size, bytes) = self.text_system().rasterize_glyph(&params)?;"
edit(window, raster, "let _raster = crate::native::start(6); " + raster, 2)
anchor = '})?\n                .expect("Callback above only errors or returns Some");'
edit(window, anchor, anchor.replace("})?", "}).inspect_err(|_| crate::native::count(28, 1))?"), 2)
for kind in ("Monochrome", "Subpixel", "Polychrome"):
    source = window.read_text()
    start = source.index("self.next_frame.scene.insert_primitive(" + kind + "Sprite {",
                         source.index("pub fn paint_glyph("))
    old = source[start:source.index("});", start) + 3]
    new = "let kept = " + old.replace("insert_primitive(", "try_insert_primitive(")[:-2]
    edit(window, old, new + ".into()); crate::native::count(if kept { 26 } else { 27 }, 1);")
with (evidence / f"{side}-gpui.patch").open("w") as out:
    for f, old in original.items():
        name = str(f.relative_to(dest))
        out.writelines(difflib.unified_diff(old.splitlines(True), f.read_text().splitlines(True),
                                           "a/" + name, "b/" + name))

editor = root / "crates/storm-editor/src/editor.rs"
probe = editor.with_name("scroll_work.rs")
app = root / "crates/storm-app/src/perf/scroll_work.rs"
# Use the original canvas even in the feature build. The original T121 job is untouched.
edit(editor, "self.scroll_control = true;", "self.scroll_control = false;")
anchor = "let _rows = Probe::time(&self.work, Phase::Rows);"
edit(editor, anchor, anchor + """
        if let Some(probe) = &self.work {
            probe.canvas(self.bounds.size.width.as_f32(), self.bounds.size.height.as_f32());
        }""")
for lane, call in enumerate(("text_system.layout_line(text.as_str(), font_size, &run, None)",
                             "text_system.shape_line(number, font_size, &run, None)")):
    edit(editor, call, "{ let _scope = gpui_kit::native::row(_rows.is_some(), "
         + str(lane) + ", 0); " + call + " }")
anchor = "let painting = Probe::time(&frame.work, Phase::Paint);"
edit(editor, anchor, anchor + """
    if let Some(observer) = &frame.work {
        if std::env::var_os("NATIVE_ROW_CONTROL").is_some() {
            gpui_kit::native::control(window, cx, bounds.origin);
            println!("openstorm-perf {{\\"event\\":\\"native_row_costs\\"}}");
            std::process::exit(0);
        }
        observer.colors(frame.lines.iter().map(|(i, line, _)| (*i, line.colors.as_slice())));
    }""")
for lane, call in enumerate(("if let Err(error) = paint_colored(", "report(number.paint(")):
    edit(editor, call, "let _scope = gpui_kit::native::row(painting.is_some(), "
         + str(lane) + ", 5);\n                " + call)
# A and C predate viewport reuse.
if side != "B":
    edit(probe, "pub struct Work {", "pub struct Work {\n    pub reused: usize,")
    edit(app, '"jobs": w.jobs,', '"reused": w.reused, "jobs": w.jobs,')
edit(probe, "pub struct Work {", """pub struct Work {
    pub canvas: [f32; 2],
    pub overlap_same_changed: [[usize; 2]; 2],
    pub cpu: [u64; 3],""")
edit(probe, "struct State {", """struct State {
    colors: std::collections::BTreeMap<usize, Vec<(usize, gpui_kit::Hsla)>>,""")
edit(probe, "clock,\n            previous:", "clock, colors: Default::default(),\n            previous:")
edit(probe, "impl Probe {", """impl Probe {
    pub(crate) fn canvas(&self, x: f32, y: f32) {
        let mut state = self.0.borrow_mut();
        if state.previous.is_some() { state.work.canvas = [x, y]; }
    }
    pub(crate) fn colors<'a>(&self, rows: impl Iterator<Item=(usize, &'a [(usize, gpui_kit::Hsla)])>) {
        let mut s = self.0.borrow_mut();
        let slot = usize::from(s.previous.is_some());
        let mut old = std::mem::take(&mut s.colors);
        for (i, colors) in rows {
            let mut last = old.remove(&i);
            if let Some(prior) = &last {
                s.work.overlap_same_changed[slot][usize::from(prior.as_slice() != colors)] += 1;
            }
            let mut retained = last.take().unwrap_or_default();
            retained.clear();
            retained.extend_from_slice(colors);
            s.colors.insert(i, retained);
        }
    }
""")
edit(probe, "Phase, Instant);", "Phase, Instant, u64);")
edit(probe, "phase, (state.clock)()))", "phase, (state.clock)(), gpui_kit::native::cpu()))")
edit(probe, "let Self(probe, phase, start) = self;", """let Self(probe, phase, start, cpu) = self;
        let delta = gpui_kit::native::cpu().checked_sub(*cpu).unwrap();""")
edit(probe, "state.work.durations[*phase as usize] += elapsed;",
     "state.work.durations[*phase as usize] += elapsed; state.work.cpu[*phase as usize] += delta;")

edit(app, "const LIMIT: usize = 1_000;", """const LIMIT: usize = 1_000;

fn cpu() -> u64 {
    use rustix::time::{ClockId, clock_gettime};
    Duration::try_from(clock_gettime(ClockId::ThreadCPUTime)).unwrap().as_nanos().try_into().unwrap()
}""")
edit(app, "    work: Work,", "    work: Work,\n    native: gpui_kit::native::Counts,\n    cpu: u64,")
edit(app, '"phases_ns": phases,', '''"native": self.native, "phase_cpu": w.cpu, "cpu": self.cpu,
            "canvas": w.canvas, "overlap": w.overlap_same_changed, "phases_ns": phases,''')
edit(app, "    overflow: bool,", "    overflow: bool,\n    start: u64,")
edit(app, "            overflow: false,", "            overflow: false, start: 0,")
edit(app, "self.probe.begin(before.clone());", """self.start = cpu();
            gpui_kit::native::begin(cpu);
            self.probe.begin(before.clone());""")
edit(app, "self.clamp = Some(after);", """self.clamp = Some(after);
            if self.enabled { gpui_kit::native::finish(); }""")
edit(app, "let work = self.probe.take();", """let (cpu, native) = if self.enabled {
            (cpu().checked_sub(self.start).unwrap(), gpui_kit::native::finish())
        } else { (0, Default::default()) };
        let work = self.probe.take();""")
edit(app, "            work,\n        });", "            work, cpu, native,\n        });")
edit(app.parent.with_suffix(".rs"), "    start_editor(session, handle, cx);", """
    if std::env::var_os("NATIVE_ROW_CONTROL").is_some() {
        gpui_kit::native::open_control_window(cx);
    }
    start_editor(session, handle, cx);""")

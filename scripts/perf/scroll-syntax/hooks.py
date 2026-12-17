"""Instrument the T121 control and extend T126's checked interval stack."""
from pathlib import Path
from build import edit


def mount(editor, probe, app, revision):
    edit(editor, "    pub fn scroll_top(&self) -> f64 {", """
    pub fn mounted(&self, scale: f32) -> [f32; 5] {
        let b = self.bounds;
        [b.origin.x.as_f32(), b.origin.y.as_f32(), b.size.width.as_f32(),
         b.size.height.as_f32(), scale]
    }
    pub fn scroll_top(&self) -> f64 {""")
    edit(editor, "editor.update_bounds(bounds, cx);\n                            editor.sync_brackets",
         """editor.update_bounds(bounds, cx);
                            if editor.scroll_control {
                                let v = editor.layout().visible_lines();
                                crate::scroll_work::observe(editor.mounted(window.scale_factor()), [v.start, v.end]);
                            }
                            editor.sync_brackets""")
    edit(probe, "impl Probe {", """
type Mount = ([f32; 5], [usize; 2]);
thread_local! {
    static MOUNTS: RefCell<Vec<Mount>> = const { RefCell::new(Vec::new()) };
}
pub fn observe(bounds: [f32; 5], visible: [usize; 2]) {
    MOUNTS.with_borrow_mut(|v| { assert!(v.len() < 128); v.push((bounds, visible)); });
}
pub fn mounts() -> Vec<Mount> { MOUNTS.take() }

impl Probe {""")
    edit(probe, "pub struct Work {", """pub struct Work {
    pub events: [Vec<bool>; 2],
    pub palette: [u64; 2],""")
    edit(probe, "let mut last = old.remove(&i);", """
            use std::hash::{Hash, Hasher};
            let mut h = std::hash::DefaultHasher::new();
            (s.work.palette[slot], i, colors.len()).hash(&mut h);
            for (len, c) in colors {
                (len, [c.h, c.s, c.l, c.a].map(f32::to_bits)).hash(&mut h);
            }
            s.work.palette[slot] = h.finish();
            let mut last = old.remove(&i);""")
    for field, ix in (("gap", 0), ("jobs", 1)):
        anchor = f"state.work.{field}[usize::from(delivery)] += 1;"
        edit(probe, anchor, anchor + f" state.work.events[{ix}].push(delivery);")
    edit(app.parent.with_suffix(".rs"), "trace.begin(editor.layout().visible_lines());",
         "trace.bounds = editor.mounted(window.scale_factor()); trace.begin(editor.layout().visible_lines());")
    edit(app, "    start: u64,", "    start: u64,\n    pub(super) bounds: [f32; 5],")
    edit(app, "start: 0,", "start: 0, bounds: [0.; 5],")
    edit(app, 'std::env::var("OPENSTORM_SCROLL_WORK").ok()? == "on"',
         'match std::env::var("OPENSTORM_SCROLL_WORK").unwrap().as_str() { "on"=>true, "off"=>false, _=>panic!() }')
    edit(app, "struct Record {", """struct Record {
    bounds: [f32; 5],
    mounts: Vec<([f32; 5], [usize; 2])>,
    details: gpui_kit::native::Details,""")
    edit(app, "work, cpu, native,", """work, cpu, native, bounds: self.bounds,
            mounts: storm_editor::scroll_work::mounts(),
            details: gpui_kit::native::details(),""")
    edit(app, '"index": self.index,', '''"index": self.index,
            "bounds": self.bounds, "mounts": self.mounts, "details": self.details,
            "events": w.events, "palette": w.palette,''')
    edit(app, "let Self {\n            path,", """let terminal = (self.bounds, storm_editor::scroll_work::mounts());
        let Self {
            path,""")
    edit(app, '"enabled": enabled,', f'''"revision": "{revision}",
                    "pid": std::process::id(), "terminal": terminal,
                    "run": std::env::var("GITHUB_RUN_ID").unwrap(), "head": std::env::var("REVIEWED").unwrap(),
                    "slot": std::env::var("SYNTAX_SLOT").unwrap(), "enabled": enabled,''')


def counters(file):
    edit(file, "const PARENT: [Option<usize>; 7] = [None, Some(0), Some(1), Some(2), Some(2), None, Some(5)];",
         """const PARENT: [Option<usize>; 11] = [
    None, Some(0), Some(1), Some(10), Some(2), None, Some(5),
    Some(4), Some(4), Some(4), Some(2)
];
// CTLine, extraction, conversion, attribution. Then input, runs and output.
pub type Details = [[u64; 17]; 2];
thread_local! {
    static EXTRA: RefCell<Details> = const { RefCell::new([[0; 17]; 2]) };
}
pub fn details() -> Details { EXTRA.take() }
pub fn active() -> bool { LANE.get().is_some() }
pub fn mark(index: usize, value: impl std::hash::Hash) {
    use std::hash::{Hash, Hasher};
    if let Some(i) = LANE.get() {
        EXTRA.with_borrow_mut(|v| {
            let mut h = std::hash::DefaultHasher::new();
            (v[i][index], value).hash(&mut h);
            v[i][index] = h.finish();
        });
    }
}
fn record(kind: usize, offset: usize, n: u64) {
    if kind < 7 {
        count(kind * 3 + offset, n);
    } else {
        EXTRA.with_borrow_mut(|v| v[LANE.get().unwrap()][(kind - 7) * 3 + offset] += n);
    }
}""")
    anchor = "pub type Details = [[u64; 17]; 2];"
    edit(file, anchor, anchor + "\n" + Path(__file__).with_name("identity.rs").read_text())
    for old, new in (("count(kind * 3, 1)", "record(kind, 0, 1)"),
                     ("count(self.0 * 3 + 1,", "record(self.0, 1,"),
                     ("count(self.0 * 3 + 2,", "record(self.0, 2,")):
        edit(file, old, new)
    edit(file, "let tab = start(3);", "let attr = start(10); let tab = start(3);")
    edit(file, "drop(tab);", "drop(tab); drop(attr);")
    edit(file, "let line = start(4);", """let line = start(4);
        let create = start(7); tick(35, 25); drop(create);
        let extract = start(8); tick(45, 32); drop(extract);
        let convert = start(9); tick(60, 43); drop(convert);
        assert_eq!(super::details()[0][..12],
                   [1,10000,7, 1,10000,7, 1,15000,11, 1,5000,4]);""")
    edit(file, "fn native_row_costs() {", "fn syntax_scroll_phases() {")
    edit(file, "assert_eq!(body, warm);", """assert_eq!(body, warm);
    assert_eq!(details()[0][0], 1);
    let sample = |value: &str| {
        begin(|| 0);
        let mut run = runs[0].clone();
        run.len = value.len();
        {
            let _scope = row(true, 0, 0);
            let line = system.layout_line(value, size, &[run], None);
            assert!(line.runs.len() > 1);
        }
        finish();
        let data = details()[0];
        assert!(data[12..].iter().all(|n| *n != 0));
        data[12..].to_vec()
    };
    let a = sample("e\\u{301}\\t😀");
    let b = sample("😀\\te\\u{301}");
    assert!(a[..3].iter().zip(&b).all(|(x, y)| x != y));
    let swapped = |reverse: bool| {
        let mut parts = [runs[0].clone(), runs[0].clone(), runs[0].clone()];
        for part in &mut parts { part.len = 2; }
        parts[1].font = font("Menlo");
        parts[2].font = font("Helvetica");
        if reverse { parts.swap(1, 2); }
        begin(|| 0);
        {
            let _scope = row(true, 0, 0);
            let line = system.layout_line("AABBBB", size, &parts, None);
            assert_eq!(line.runs.len(), 3);
        }
        finish();
        details()[0][12..].to_vec()
    };
    let (c, d) = (swapped(false), swapped(true));
    assert_eq!((c[0], c[4]), (d[0], d[4]));
    assert_ne!(c[3], d[3]);
    assert_ne!(c[1], d[1]);
    std::fs::write(std::env::var_os("IDENTITY").unwrap(), format!("{a:?} {b:?} {c:?} {d:?}")).unwrap();""")


def instrument(ctx):
    counters(ctx["files"][0])
    apple = ctx["apple"]
    edit(apple, "struct TabParagraphStyle(CFType);", "struct TabParagraphStyle(CFType, u64);")
    edit(apple, "                    })\n                });\n            unsafe {\n                string.set_attribute(",
         """                    }, interval.to_bits())
                });
            gpui::native::tabs(paragraph_style.1);
            unsafe {
                string.set_attribute(""")
    edit(apple, "let _inner = gpui::native::start(2);", """let _inner = gpui::native::start(2);
        let attr = gpui::native::start(10);
        gpui::native::mark(12, ("row", text, font_runs.len()));""")
    edit(apple, "&self.sized_font(run.font_id, font_size),", """&{
                            let sized = self.sized_font(run.font_id, font_size);
                            if gpui::native::active() {
                                gpui::native::attributed(text_run, utf16_start, utf16_end,
                                    &sized.postscript_name(), sized.pt_size().to_bits());
                            }
                            sized
                        },""")
    edit(apple, "let native = gpui::native::start(4);", """drop(attr);
        let native = gpui::native::start(4);
        let create = gpui::native::start(7);""")
    edit(apple, "let glyph_runs = line.glyph_runs();", """drop(create);
        let mut extract = gpui::native::start(8);
        let glyph_runs = line.glyph_runs();
        gpui::native::mark(13, ("runs", glyph_runs.len()));""")
    edit(apple, "let font_id = self.id_for_native_font(font);", """if gpui::native::active() {
                gpui::native::resolved(&font.postscript_name(), font.pt_size().to_bits(), run.glyph_count());
            }
            let font_id = self.id_for_native_font(font);""")
    start = "for ((&glyph_id, position), &glyph_utf16_ix) in run"
    end = "let glyph_utf16_ix = usize::try_from(glyph_utf16_ix).unwrap();"
    source = apple.read_text()
    edit(apple, source[source.index(start):source.index(end) + len(end)], """let ids = run.glyphs();
            let positions = run.positions();
            let indices = run.string_indices();
            drop(extract);
            let convert = gpui::native::start(9);
            for ((&glyph_id, position), &glyph_utf16_ix) in ids.iter().zip(positions.iter()).zip(indices.iter()) {
                let glyph_utf16_ix = usize::try_from(glyph_utf16_ix).unwrap();""")
    edit(apple, "glyphs.push(ShapedGlyph {", """gpui::native::emitted(glyph_id,
                    (position.x as f32).to_bits(), (position.y as f32).to_bits(),
                    glyph_utf16_ix, ix_converter.utf8_ix, self.is_emoji(font_id));
                glyphs.push(ShapedGlyph {""")
    edit(apple, "            }\n        }\n        drop(native);", """            }
            drop(convert);
            extract = gpui::native::start(8);
        }
        drop(extract);
        drop(native);""")

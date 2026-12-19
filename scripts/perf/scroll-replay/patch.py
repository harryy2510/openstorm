"""Add the replay seam after applying T130's unmodified mounted probes."""
from pathlib import Path
import sys

here = Path(__file__).resolve().parent
sys.path.insert(0, str(here.parent / "scroll-syntax"))
import build
from build import edit, git

root, side = Path(sys.argv[1]), sys.argv[2]
reuse = here.parent / "scroll-reuse"
editor = root / "crates/storm-editor/src/editor.rs"
probe = editor.with_name("scroll_work.rs")
driver = root / "crates/storm-app/src/perf.rs"
app = driver.parent / "perf/scroll_work.rs"
if side == "B":
    build.SOURCE["B"] = "294326bbce595180d01e0ad97c4cfcf3101b7e6d"
    # B already has T121.
    build.transplant = lambda _: None
build.prepare(root, side)
if side == "B":
    with probe.open("a") as out:
        print((reuse / "mounted.rs").read_text(), file=out)
    edit(editor, "let previous = previous.filter(|old| reusable && old.style == style);",
         """let previous = previous.filter(|old| reusable && old.style == style)
            .filter(|old| self.scroll_control && crate::scroll_work::select(&old.visible, &visible));""")
    edit(editor, "let (_, shaped, number) = &old.lines[display - old.visible.start];",
         """crate::highlight::tape::borrow_row();
                let (_, shaped, number) = &old.lines[display - old.visible.start];""")
else:
    with probe.open("a") as out:
        print("pub fn selection() -> [usize; 2] { [0, 0] }", file=out)

with editor.with_name("highlight.rs").open("a") as out:
    print((here / "tape.rs").read_text(), file=out)
edit(editor, "fn sync_highlights(&mut self, cx: &mut Context<Self>) {", """
    pub fn release_gap(&mut self, started: bool, cx: &mut Context<Self>) {
        if let Some(output) = crate::highlight::tape::advance(started) {
            self.finish_highlight(output, cx);
            crate::highlight::tape::released();
        }
    }

    fn sync_highlights(&mut self, cx: &mut Context<Self>) {
        if !self.scroll_control { return; }""")
spawn = "let work = cx.background_executor().spawn(async move { job.run() });"
edit(editor, spawn, "")
edit(editor, "self.highlight_task = Some(cx.spawn(async move |this, cx| {", """
        let Some(id) = crate::highlight::tape::request(&job) else { return };
        """ + spawn + """
        self.highlight_task = Some(cx.spawn(async move |this, cx| {""")
edit(editor, "this.update(cx, |editor, cx| editor.finish_highlight(output, cx))",
     "this.update(cx, |_, _| crate::highlight::tape::live(id, output))")
edit(editor, "self.sync_highlights(cx);\n        if changed {", """
        assert!(changed);
        crate::highlight::tape::accepted(self.highlighter.as_ref().unwrap());
        self.sync_highlights(cx);
        if changed {""")
edit(editor, "let painting = Probe::time(&frame.work, Phase::Paint);", """
    let painting = Probe::time(&frame.work, Phase::Paint);
    crate::highlight::tape::painted(frame.lines.iter().map(|(i, line, _)| (*i, line.colors.as_slice())));""")
edit(driver, "let next = driver.borrow_mut().next();", """
    let next = driver.borrow_mut().next();
    if !matches!(next, Step::Done) {
        let started = driver.borrow().highlighted;
        editor.update(cx, |editor, cx| editor.release_gap(started, cx));
    }""")
# Paint the separate unmoved clamp as well, without starting another D14 sample.
edit(driver, "editor.scroll_by(delta, cx);", """editor.scroll_by(delta, cx);
                if editor.scroll_top() == before { cx.notify(); }""")
edit(app, "Some(Self::new(path.into(), enabled))", """
        if std::env::var_os("NATIVE_ROW_CONTROL").is_some() {
            return Some(Self::new(path.into(), enabled));
        }
        let entries = std::env::var_os("REPLAY_FILE").map(|file| {
            assert!(std::fs::metadata(&file).unwrap().len() <= 32_000_000);
            serde_json::from_slice(&std::fs::read(file).unwrap()).unwrap()
        });
        storm_editor::highlight::tape::preload(entries,
            std::env::var("FIXTURE_BYTES").unwrap().parse().unwrap());
        Some(Self::new(path.into(), enabled))""")
edit(app, "let terminal = (self.bounds,", """
        let (accepted, paints, borrowed) = storm_editor::highlight::tape::finish();
        let selection = storm_editor::scroll_work::selection();
        let terminal = (self.bounds,""")
edit(app, '"enabled": enabled,', '''"enabled": enabled, "selection": selection,
                    "accepted": accepted, "paints": paints, "borrowed": borrowed,''')
(build.OUT / f"{side}.patch").write_text(git("-C", str(root), "diff"))

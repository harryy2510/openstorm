"""Install only in disposable, clean, pinned worktrees. Run preflight before measurement."""
import os
from pathlib import Path
import re
import subprocess
import sys

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent / "scroll-syntax"))
import build

PINS = {s: build.SOURCE[s] for s in "PM"}
PINS["B"] = "294326bbce595180d01e0ad97c4cfcf3101b7e6d"
SWITCH = "let previous = previous.filter(|old| reusable && old.style == style);"
SPAWN = "let work = cx.background_executor().spawn(async move { job.run() });"
RECEIPT = """let output = work.await;
            this.update(cx, |editor, cx| editor.finish_highlight(output, cx))
                .ok();"""
FINISH = """let changed = self
            .highlighter
            .as_mut()
            .is_some_and(|highlighter| highlighter.finish(output));
        self.sync_highlights(cx);
        if changed {
%s            cx.notify();
        }
    }"""
CLEAR = """            // A new syntax window can recolor unchanged text.
            self.viewport.take();
"""
START = """Step::Scroll => {
            let start = Instant::now();
            std::thread::sleep(injected_delay());
            let moved = editor.update(cx, |editor, cx| {"""
STOP = """let elapsed = start.elapsed();
            #[cfg(feature = "scroll-work")]
            if let Some(trace) = &mut self.trace {
                trace.finish(Some(elapsed));
            }
            let us = u64::try_from(elapsed.as_micros()).unwrap_or(u64::MAX);"""


def once(text, site, replacement):
    if text.count(site) != 1:
        raise ValueError(f"unrecognized live site {site}")
    return text.replace(site, replacement)


def delivery(editor, b):
    block = SPAWN + """
        #[cfg(feature = "scroll-work")]
        if let Some(probe) = &self.work {
            probe.job(false);
        }
        self.highlight_task = Some(cx.spawn(async move |this, cx| {
            """ + RECEIPT + """
        }));"""
    editor = once(editor, block, block)
    editor = once(editor, RECEIPT, RECEIPT)
    editor = once(editor, SPAWN, """let ticket = self.scroll_control.then(|| job.live_ticket());
        #[cfg(test)]
        let hold = live::hold_worker();
        let work = cx.background_executor().spawn(async move {
            if let Some(t) = &ticket { t.start(); }
            #[cfg(test)]
            if let Some(gate) = hold { gate.wait().await; }
            let output = job.run();
            if let Some(t) = ticket { output.live_finish(t); }
            output
        });""")
    site = FINISH % (CLEAR if b else "")
    probe = """#[cfg(feature = "scroll-work")]
        if let Some(probe) = &self.work
            && self
                .highlighter
                .as_ref()
                .is_some_and(|h| h.accepts(&output))
        {
            probe.job(true);
        }
        """
    return once(editor, probe + site, """if self.scroll_control { output.live_receive(); }
        """ + probe + site.replace("self.sync_highlights(cx);", """if self.scroll_control {
            live::resync(self.highlighter.as_ref().unwrap().version(), changed,
                || self.sync_highlights(cx));
        } else { self.sync_highlights(cx); }""").replace("cx.notify();\n        }",
        """cx.notify();
            if self.scroll_control { live::invalidated(true); }
        } else if self.scroll_control { live::invalidated(false); }"""))


def driver(text):
    text = once(text, START, START.replace("std::thread::sleep(injected_delay());",
        "if live::installed() { live::dispatch(start); } else { std::thread::sleep(injected_delay()); }"))
    text = once(text, STOP, STOP.replace("let elapsed = start.elapsed();", """let stop = Instant::now();
            #[cfg(not(all(feature = "scroll-work", test)))]
            let elapsed = stop.checked_duration_since(start).unwrap();
            #[cfg(not(all(feature = "scroll-work", test)))]
            if live::installed() { live::painted(Some(stop)); }"""))
    for site, add in [
        ("self.highlighted = true;", "if live::installed() { live::initial(); }"),
        ("self.missed += 1;", "if live::installed() { live::miss(); }"),
        ("editor.scroll_by(delta, cx);",
         "if live::installed() && editor.scroll_top() == before { cx.notify(); }"),
        ("fn painted(&mut self, painted: Painted) {",
         "if live::installed() && self.scrolled_to_end && live::moving() { live::painted(None); }"),
    ]:
        text = once(text, site, site + "\n            " + add)
    return text + "\nuse storm_editor::live;\n"


def viewport(text, b):
    if b:
        return once(text, SWITCH, SWITCH[:-1] + """
            .filter(|old| crate::scroll_work::select(&old.visible, &visible));""")
    if SWITCH in text:
        raise ValueError("unexpected cache")
    return text


def frames(text, b):
    # T182 follows owned lines. B also paints shared lines, so take just
    # their accumulated glyph calls and leave the cached layout intact.
    text = viewport(text, b)
    for site, replacement in [
        ("scroll_control: false,", "scroll_control: live::installed(),"),
        ("struct Frame {", "struct Frame {\n    prepared: Option<scroll_frame::Prepared>,"),
        ("struct ColoredLine {", "struct ColoredLine {\n    trace: Option<scroll_frame::Trace>,"),
        ("let _sync = Probe::time(&self.work, Phase::Sync);", """let _sync = Probe::time(&self.work, Phase::Sync);
        let _phase = self.scroll_control.then(live::sync);"""),
        ("                            editor.update_bounds(bounds, cx);",
         """                            if editor.scroll_control { live::prepaint(); }
                            editor.update_bounds(bounds, cx);"""),
        ("let _rows = Probe::time(&self.work, Phase::Rows);", """let _rows = Probe::time(&self.work, Phase::Rows);
        let mut prepared = self.scroll_control.then(|| {
            let mut observer = scroll_frame::Observer::new(scroll_frame::publish);
            observer.source = live::prepare();
            observer.prepare(self.bounds, &self.layout(), window)
        });"""),
        ("layout: text_system.layout_line(text.as_str(), font_size, &run, None),",
         """trace: prepared.as_mut().map(|p| p.shape(line, &text)),
                    layout: text_system.layout_line(text.as_str(), font_size, &run, None),"""),
        ("        Frame {\n            #[cfg(feature", """        if prepared.is_some() { live::prepared(); }
        Frame {
            prepared,
            #[cfg(feature"""),
        ("let Frame {\n        #[cfg(feature", """let Frame {
        mut prepared,
        #[cfg(feature"""),
        ("let painting = Probe::time(&frame.work, Phase::Paint);",
         """let painting = Probe::time(&frame.work, Phase::Paint);
    if frame.prepared.is_some() { live::paint(); }"""),
        ("if glyph.is_emoji {", """if let Some(trace) = &line.trace { trace.glyph(glyph.index, at, color); }
            if glyph.is_emoji {"""),
        ("if let Some(number) = number {\n                let number_x = px(gutter_right)",
         """let gutter = number.as_ref().map(|n| n.text.as_str().parse().unwrap());
            if let Some(number) = number {
                let number_x = px(gutter_right)"""),
        ("                report(Err(error));\n            }\n        }\n        for (position, hint)",
         """                report(Err(error));
            }
            if let Some(p) = &mut prepared { p.row(DISPLAY, &text, gutter); }
        }
        for (position, hint)""".replace("DISPLAY", "*line" if b else "line")),
        ("drop(painting);", """drop(painting);
    if let Some(p) = prepared { p.finish(bounds); }"""),
    ]:
        text = once(text, site, replacement)
    return text + "\nuse crate::live;\nmod scroll_frame;\n"


def observer():
    path = HERE.parents[2] / "crates/storm-editor/src/editor/scroll_frame.rs"
    text = path.read_text()
    for old, new in [
        ("line: ColoredLine", "line: &ColoredLine"),
        ("line.trace.unwrap()", "line.trace.as_ref().unwrap()"),
        ("trace.ink.into_inner()", "trace.ink.take()"),
        ("colors: line.colors,", "colors: line.colors.clone(),"),
    ]:
        text = once(text, old, new)
    return text + """
pub(super) fn publish(sample: Sample) {
    if let Some(source) = sample.source {
        let mut palette = DefaultHasher::new();
        for row in &sample.rows { (row.display, &row.colors).hash(&mut palette); }
        live::consumed(source, palette.finish(), sample.borrowed, digest(&sample.rows));
    }
}
"""


def mount(root, side):
    git = lambda *args: build.git("-C", str(root), *args)
    if git("rev-parse", "HEAD").strip() != PINS[side] or git("status", "--porcelain"):
        raise ValueError("use a clean pinned disposable tree")
    build.parents(build.git("show", "-s", "--format=%P", PINS["M"]).split())
    b = side == "B"
    if not b:
        build.transplant(root)
    src = root / "crates/storm-editor/src"
    app = root / "crates/storm-app/src"
    editor = src / "editor.rs"
    editor.write_text(frames(delivery(editor.read_text(), b), b))
    for name in ("live.rs", "recorder.rs"):
        (src / name).write_text((HERE / name).read_text())
    (src / "editor/scroll_frame.rs").write_text(observer())
    with (src / "lib.rs").open("a") as out:
        print("pub mod live; mod recorder;", file=out)
    highlight = src / "highlight.rs"
    text = highlight.read_text()
    store = "self.cancel.store(true, Ordering::Relaxed);"
    if text.count(store) != 3:
        raise ValueError("cancel sites")
    highlight.write_text(text.replace(store, "crate::live::cancel(&self.cancel); " + store)
                         + (HERE / "highlight_hooks.rs").read_text())
    if b:
        with (src / "scroll_work.rs").open("a") as out:
            print((HERE.parent / "scroll-reuse/mounted.rs").read_text(), file=out)
    with (src / "editor/scroll_work_tests.rs").open("a") as out:
        print((HERE / "delivery_test.rs").read_text().replace("CLEAR_VIEWPORT",
              "e.viewport.take();" if b else ""), file=out)
    perf = app / "perf.rs"
    perf.write_text(driver(perf.read_text()))
    platform = "let app = gpui_kit::application();"
    build.edit(app / "main.rs", platform, """if std::env::var_os("OPENSTORM_SCROLL_OUTPUT").is_some() {
        for key in ["REPLAY_FILE", "OPENSTORM_PERF_DELAY_US"] { assert!(std::env::var_os(key).is_none()); }
        let on = match std::env::var("OPENSTORM_SCROLL_WORK").unwrap().as_str() {
            "on" => true, "off" => false, _ => panic!("invalid mode"),
        };
        use std::time::{Duration, Instant};
        storm_editor::live::install(on, on.then(Instant::now), || Some(Instant::now()), || {
            use rustix::time::{clock_gettime, ClockId};
            Duration::try_from(clock_gettime(ClockId::ThreadCPUTime)).ok()?.as_nanos().try_into().ok()
        });
    }
    """ + platform)
    trace = app / "perf/scroll_work.rs"
    build.edit(trace, "if moved {", """if storm_editor::live::installed() {
            storm_editor::live::movement(self.pending.as_ref().unwrap().0.clone(), after.clone(), moved);
        }
        if moved {""")
    build.edit(trace, "        cx.background_executor()", """        let frozen = storm_editor::live::freeze();
        cx.background_executor()""")
    build.edit(trace, "let steps = records.into_iter()", """let mut rows = Vec::new();
                let count = frozen.emit(&mut rows).unwrap();
                let journal: Vec<_> = serde_json::Deserializer::from_slice(&rows)
                    .into_iter::<serde_json::Value>().collect::<Result<_, _>>().unwrap();
                assert_eq!(count, journal.len());
                let steps = records.into_iter()""")
    build.edit(trace, '"enabled": enabled,', '"journal": journal, "count": count, "enabled": enabled,')


def require_pass(log):
    if len(re.findall(r"^test editor::scroll_work_tests::live_mount_delivery \.\.\. ok$", log, re.M)) != 1:
        raise ValueError("missing mounted delivery pass")


def preflight(root, side):
    mount(root, side)
    for mode in ("R", "U") if side == "B" else (side,):
        log = subprocess.check_output(
            ["cargo", "test", "--locked", "-p", "storm-editor", "--features", "scroll-work",
             "live_mount_delivery", "--", "--color", "never"], cwd=root, text=True,
            env=dict(os.environ, REUSE_PATH=mode))
        print(mode, log, flush=True)
        require_pass(log)


if __name__ == "__main__":
    preflight(Path(sys.argv[1]).resolve(), sys.argv[2])

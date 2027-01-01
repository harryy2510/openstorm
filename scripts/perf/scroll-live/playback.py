"""Layer on T184's disposable tree. T139 owns composition and launch."""
import os
from pathlib import Path
import re
import subprocess

from mount import HERE, once

SUPPRESS = "if ticket.is_some() && live::playback::active() { return; }"
TICKET = "let ticket = self.scroll_control.then(|| job.live_ticket());"
FRAME = "editor.frame(bounds.origin, appearance, focused, window)"
SYNC = """editor.sync_fold(cx);
                            editor.sync_highlights(cx);
                            let layout = editor.layout();"""
STEP = """let next = driver.borrow_mut().next();
    match next {"""
MAIN = 'for key in ["REPLAY_FILE", "OPENSTORM_PERF_DELAY_US"]'
PLATFORM = "let app = gpui_kit::application();"


def editor(text):
    text = once(text, TICKET, TICKET + "\n        " + SUPPRESS)
    text = once(text, "if editor.scroll_control { live::prepaint(); }",
                """if editor.scroll_control {
                                live::prepaint();
                                editor.playback_delivery(cx);
                            }""")
    text = once(text, SYNC, SYNC.replace("let layout", "editor.playback_delivery(cx);\n                            let layout"))
    text = once(text, FRAME, f"""let frame = {FRAME};
                            editor.playback_delivery(cx);
                            frame""")
    return text + """
impl Editor {
    pub fn playback_delivery(&mut self, cx: &mut Context<Self>) {
        if self.scroll_control {
            while let Some(output) = live::playback::next() {
                self.finish_highlight(output, cx);
            }
        }
    }
}
"""


def driver(text):
    # A miss retires the previous dispatch inside next(). Visit both sides
    # without starting a second dispatch or moving either D14 endpoint.
    release = """if live::playback::active() {
        editor.update(cx, |editor, cx| editor.playback_delivery(cx));
    }"""
    text = once(text, STEP, release + "\n    " + STEP.replace("match next", release + "\n    match next"))
    site = "editor.scroll_by(delta, cx);"
    return once(text, site, site + "\n                editor.playback_delivery(cx);")


def main(text):
    text = once(text, MAIN, 'for key in ["OPENSTORM_PERF_DELAY_US"]')
    site = "storm_editor::live::install(on, on.then(Instant::now),"
    text = once(text, site, "storm_editor::live::playback::preload(on);\n        " + site)
    text = once(text, PLATFORM, """assert_eq!(std::env::var_os("REPLAY_FILE").is_some(),
        storm_editor::live::playback::active());
    """ + PLATFORM)
    if text.index("playback::preload") >= text.index(PLATFORM):
        raise ValueError("late playback setup")
    return text


def live(text):
    # The pending job remains in Clamp. Its editor can be dropped after
    # freeze without feeding a teardown cancellation to the exhausted tape.
    end = "s.sink.rec.freeze().unwrap()"
    text = once(text, end, "if playback::active() { s.active.take(); }\n        " + end)
    site = "self.rec.record(event, at, self.wall, self.cpu);"
    return once(text, site, "playback::observe(&event);\n        " + site) + "\npub mod playback;\n"


def mount_playback(root):
    src = root / "crates/storm-editor/src"
    app = root / "crates/storm-app/src"
    for path, patch in [(src / "editor.rs", editor), (src / "live.rs", live),
                        (app / "perf.rs", driver), (app / "main.rs", main)]:
        path.write_text(patch(path.read_text()))
    (src / "live").mkdir(exist_ok=True)
    for name in ("live/playback.rs", "tape.rs"):
        with (src / name).open("x") as out:
            out.write((HERE / Path(name).name).read_text())
    check = """
            let [u, r] = crate::scroll_work::selection();
            assert!(if path == "R" { u == 0 && r > 0 } else { path == "U" && u > 0 && r == 0 });
    """ if "crate::scroll_work::select(" in (src / "editor.rs").read_text() else ""
    frames = src / "editor/scroll_frame.rs"
    site = "pub(super) fn publish(sample: Sample) {"
    frames.write_text(once(frames.read_text(), site, site + """
    #[cfg(test)]
    if live::moving() && sample.visible.start == 10000 {
        let [row] = &sample.rows[..] else { panic!("last row") };
        END_INK.with_borrow_mut(|v| v.push((row.glyphs, row.output)));
    }"""))
    for name, extra in [
        ("editor/scroll_frame.rs", """
#[cfg(test)]
thread_local! {
    pub(super) static END_INK: RefCell<Vec<(usize, u64)>> = const { RefCell::new(Vec::new()) };
}"""),
        ("lib.rs", "use storm_syntax::TokenKind; mod tape;"),
        ("highlight.rs", (HERE / "playback_output.rs").read_text()),
        ("editor/scroll_work_tests.rs", (HERE / "playback_test.rs").read_text().replace("CHECK_SELECTION", check)),
        ("tape.rs", """
#[cfg(test)]
pub(crate) fn script<T>(events: Vec<(Position, Event<T>)>) -> Tape<T> {
    Tape(events.into_iter().peekable())
}"""),
        ("live.rs", """
#[cfg(test)]
pub(crate) fn reset_playback() { STATE.take(); playback::reset(); }"""),
        ("live/playback.rs", """
#[cfg(test)]
pub(super) fn reset() { PLAYER.take(); }"""),
    ]:
        with (src / name).open("a") as out:
            print("\n" + extra, file=out)


def require_pass(log):
    if len(re.findall(r"^test editor::scroll_work_tests::live_playback_delivery \.\.\. ok$", log, re.M)) != 1:
        raise ValueError("missing mounted playback pass")


def preflight(root, side):
    mount_playback(root)
    for mode in ("R", "U") if side == "B" else (side,):
        log = subprocess.check_output(
            ["cargo", "test", "--locked", "-p", "storm-editor", "--features", "scroll-work",
             "live_playback_delivery", "--", "--color", "never"], cwd=root, text=True,
            env=dict(os.environ, REUSE_PATH=mode))
        print(mode, log, flush=True)
        require_pass(log)

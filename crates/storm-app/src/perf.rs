//! Perf mode, for the `storm-perf` harness. With `OPENSTORM_PERF=<session>` set, the app runs
//! one scripted session in its first window and prints one line per result on stdout: [`MARK`]
//! and then a JSON object. The harness times the process from outside, samples its memory and
//! CPU, and stops it when it has what it needs. Without the variable none of this runs.
//!
//! Frame times come from the editor's paint probe: the time from the start of a frame in which
//! a keystroke or scroll step is dispatched to the end of the editor's paint in that same frame.
//! That is the main-thread work the change costs. Waiting for the display's next refresh and the
//! GPU's present are not part of it (D14).

use std::cell::RefCell;
use std::io::Write as _;
use std::path::Path;
use std::rc::Rc;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use gpui_kit::{
    App, Entity, IntoElement, Keystroke, Modifiers, Styled as _, Window, WindowHandle, canvas,
};
use storm_editor::{Editor, Painted};

use crate::MainWindow;

mod projects;
mod search;
mod tool_workload;

pub use projects::run_projects;

/// A separate process measures both index operations without opening a window.
pub fn run_analysis(root: Option<&Path>) {
    emit(r#"{"event":"analysis_supported"}"#);
    let result = (|| {
        let root = root.ok_or("analysis fixture path is required")?;
        let path = root.join("model-2500.ts");
        let original = std::fs::read(&path)?;
        let cancel = AtomicBool::new(false);
        let start = Instant::now();
        let mut index = storm_analysis::ProjectIndex::build(root, &cancel)?;
        let cold = start.elapsed();
        if index.snapshot().len() != 5000 {
            return Err("analysis fixture must index 5000 files".into());
        }
        std::fs::write(&path, "export const value = 'updated';\n")?;
        let start = Instant::now();
        let delay = std::env::var("OPENSTORM_PERF_ANALYSIS_DELAY_US")
            .ok()
            .and_then(|value| value.parse::<u64>().ok())
            .unwrap_or_default();
        if delay != 0 {
            std::thread::sleep(Duration::from_micros(delay));
        }
        let revision = index.apply_changes(
            &[storm_workspace::FileChange {
                path: path.clone(),
                kind: storm_workspace::ChangeKind::Modified,
            }],
            &cancel,
        );
        let incremental = start.elapsed();
        std::fs::write(path, original)?;
        if revision? != 1 {
            return Err("analysis fixture save must update the index".into());
        }
        Ok::<_, Box<dyn std::error::Error>>([
            cold.as_micros() as u64,
            incremental.as_micros() as u64,
        ])
    })();
    match result {
        Ok([cold, incremental]) => emit(&format!(
            r#"{{"event":"analysis_results","samples_us":[{cold},{incremental}]}}"#
        )),
        Err(error) => {
            eprintln!("openstorm: analysis benchmark: {error}");
            emit(r#"{"event":"error","message":"analysis benchmark failed; see session log"}"#);
        }
    }
}

/// The environment variable that turns perf mode on and names the session.
pub const ENV: &str = "OPENSTORM_PERF";
/// Every perf line on stdout starts with this.
pub const MARK: &str = "openstorm-perf ";
/// Microseconds of extra main-thread work added to every timed change. Only for proving that
/// the perf gate catches a slowdown (D15); never set in a real run.
pub const DELAY_ENV: &str = "OPENSTORM_PERF_DELAY_US";
/// How many characters the typing session types.
pub const KEYSTROKES: usize = 1_000;
/// How far one scroll step moves, in lines.
pub const SCROLL_LINES: f64 = 10.;

/// The text the typing session types, over and over: TypeScript with spaces and new lines.
const SNIPPET: &str = "const total = items.reduce((sum, item) => sum + item.price, 0);\n";

/// One scripted session.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Session {
    /// Open an empty window; report its first frame. The harness then measures idle CPU and
    /// memory.
    Startup,
    /// Open the file given on the command line; report its first frame with syntax colors.
    Open,
    /// As `Open`, then type [`KEYSTROKES`] characters, one per frame.
    Type,
    /// As `Open`, then scroll to the end, [`SCROLL_LINES`] lines per frame.
    Scroll,
    /// Measure first file results for 100 Search Everywhere queries in a project.
    Search,
    /// Measure the first file with a text match in a project.
    FindInFiles,
    /// Type without splitting the minified line or waiting for syntax colors.
    LargeType,
    /// Scroll the first 10,000 visual rows of a large document.
    LargeScroll,
    /// Type with a running Node command and a Git worktree watching file changes.
    ToolType,
    /// Scroll the same workload with the side-by-side diff visible.
    ToolScroll,
}

impl Session {
    pub fn parse(name: &str) -> Option<Self> {
        match name {
            "startup" => Some(Self::Startup),
            "open" => Some(Self::Open),
            "large_type" => Some(Self::LargeType),
            "large_scroll" => Some(Self::LargeScroll),
            "type" => Some(Self::Type),
            "scroll" => Some(Self::Scroll),
            "search" => Some(Self::Search),
            "find_in_files" => Some(Self::FindInFiles),
            "tool_type" => Some(Self::ToolType),
            "tool_scroll" => Some(Self::ToolScroll),
            _ => None,
        }
    }

    /// The session `OPENSTORM_PERF` names, if any. Read once: render calls this every frame.
    pub fn from_env() -> Option<Self> {
        static SESSION: OnceLock<Option<Session>> = OnceLock::new();
        *SESSION.get_or_init(|| std::env::var(ENV).ok().as_deref().and_then(Self::parse))
    }
}

/// The injected delay [`DELAY_ENV`] asks for, read once. Zero when unset or not a number.
fn injected_delay() -> Duration {
    static DELAY: OnceLock<Duration> = OnceLock::new();
    *DELAY.get_or_init(|| {
        let us = std::env::var(DELAY_ENV)
            .ok()
            .and_then(|value| value.parse().ok())
            .unwrap_or(0);
        Duration::from_micros(us)
    })
}

/// The characters the typing session types, in order.
pub fn typed_text() -> impl Iterator<Item = char> {
    SNIPPET.chars().cycle().take(KEYSTROKES)
}

/// The keystroke that types `c`, as the keyboard would send it.
pub fn keystroke(c: char) -> Keystroke {
    let key = match c {
        '\n' => "enter".to_string(),
        ' ' => "space".to_string(),
        c => c.to_string(),
    };
    Keystroke {
        modifiers: Modifiers::default(),
        key,
        key_char: Some(c.to_string()),
    }
}

fn emit(json: &str) {
    let mut out = std::io::stdout().lock();
    // A closed pipe means the harness has gone; there is nobody left to tell.
    writeln!(out, "{MARK}{json}").ok();
    out.flush().ok();
}

/// In the startup session, reports that startup reached `phase`, so the harness can show where
/// cold start time goes. Not gated: the phases are a breakdown of `cold_start_ms`.
pub fn phase(phase: &str) {
    if Session::from_env() == Some(Session::Startup) {
        emit(&format!(r#"{{"event":"phase","phase":"{phase}"}}"#));
    }
}

/// As [`phase`], but only the first time it is called with this `flag`.
fn phase_once(flag: &AtomicBool, name: &str) {
    if Session::from_env() == Some(Session::Startup) && !flag.swap(true, Ordering::Relaxed) {
        phase(name);
    }
}

/// The main window's first render started: phase `render1`.
pub(crate) fn on_render() {
    static DONE: AtomicBool = AtomicBool::new(false);
    phase_once(&DONE, "render1");
}

/// In the startup session, an empty element painted after everything else in the main window,
/// so the first paint's end shows as phase `paint1`. Elsewhere, nothing.
pub(crate) fn paint_marker() -> Option<impl IntoElement> {
    static DONE: AtomicBool = AtomicBool::new(false);
    (Session::from_env() == Some(Session::Startup))
        .then(|| canvas(|_, _, _| {}, |_, _, _, _| phase_once(&DONE, "paint1")).absolute())
}

/// Called as a main window opens, before its first frame. In the startup session, reports the
/// end of the first frame: the start of the second one, so it may be late by one refresh but
/// never early.
pub(crate) fn on_window_open(window: &mut Window) {
    if Session::from_env() == Some(Session::Startup) {
        emit(r#"{"event":"phase","phase":"window"}"#);
        window.on_next_frame(|window, _| {
            emit(r#"{"event":"phase","phase":"frame1"}"#);
            window.on_next_frame(|_, _| emit(r#"{"event":"first_frame"}"#));
        });
    }
}

/// Starts `session` in the window that opened. Called once the first window has opened.
pub fn run(session: Session, handle: WindowHandle<MainWindow>, cx: &mut App) {
    match session {
        Session::Startup => return,
        Session::Search | Session::FindInFiles => return search::run(session, handle, cx),
        Session::ToolType | Session::ToolScroll => return tool_workload::run(session, handle, cx),
        _ => {}
    }
    start_editor(session, handle, cx);
}

fn start_editor(session: Session, handle: WindowHandle<MainWindow>, cx: &mut App) {
    let editor = handle
        .read(cx)
        .ok()
        .and_then(|window| window.editor().cloned());
    let Some(editor) = editor else {
        emit(r#"{"event":"error","message":"the session needs a file to open"}"#);
        return;
    };
    let driver = Rc::new(RefCell::new(Driver::new(session)));
    let initial_chars = editor.read(cx).buffer().len_chars();
    let probe = driver.clone();
    editor.update(cx, |editor, cx| {
        editor.set_paint_probe(Some(Rc::new(move |painted| {
            probe.borrow_mut().painted(painted);
        })));
        cx.notify();
    });
    handle
        .update(cx, |_, window, _| {
            window.on_next_frame(move |window, cx| step(driver, editor, initial_chars, window, cx));
        })
        .ok();
}

/// What the next frame does.
#[derive(Debug, PartialEq)]
enum Step {
    /// Nothing yet: the first colors have not been painted.
    Wait,
    Type(char),
    Scroll,
    /// The session is over and its results are printed.
    Done,
}

/// The state of a session between frames.
struct Driver {
    session: Session,
    ready: bool,
    text: Vec<char>,
    typed: usize,
    scrolled_to_end: bool,
    /// When the change being timed was dispatched.
    pending: Option<Instant>,
    samples_us: Vec<u64>,
    /// Changes that painted no frame before the next one was dispatched.
    missed: usize,
}

impl Driver {
    fn new(session: Session) -> Self {
        Self {
            session,
            ready: false,
            text: if session == Session::LargeType {
                vec!['x'; KEYSTROKES]
            } else {
                typed_text().collect()
            },
            typed: 0,
            scrolled_to_end: false,
            pending: None,
            samples_us: Vec::new(),
            missed: 0,
        }
    }

    /// The editor finished painting a frame.
    fn painted(&mut self, painted: Painted) {
        if !self.ready && matches!(self.session, Session::LargeType | Session::LargeScroll) {
            // Large documents can skip highlighting entirely.
            self.ready = true;
        } else if painted.highlighted && !self.ready {
            self.ready = true;
            emit(r#"{"event":"first_highlight"}"#);
        }
        if let Some(start) = self.pending.take() {
            let us = u64::try_from(start.elapsed().as_micros()).unwrap_or(u64::MAX);
            self.samples_us.push(us);
        }
    }

    fn next(&mut self) -> Step {
        use Session::{LargeScroll, LargeType, Scroll, ToolScroll, ToolType, Type};

        if !self.ready {
            return Step::Wait;
        }
        if self.pending.take().is_some() {
            self.missed += 1;
        }
        match self.session {
            Session::Startup | Session::Open | Session::Search | Session::FindInFiles => Step::Done,
            Type | LargeType | ToolType => match self.text.get(self.typed) {
                Some(&c) => {
                    self.typed += 1;
                    Step::Type(c)
                }
                None => Step::Done,
            },
            LargeScroll if self.samples_us.len() + self.missed >= 1_000 => Step::Done,
            Scroll | LargeScroll | ToolScroll if self.scrolled_to_end => Step::Done,
            Scroll | LargeScroll | ToolScroll => Step::Scroll,
        }
    }

    fn report(&self) -> String {
        let event = match self.session {
            Session::Type | Session::LargeType | Session::ToolType => "keystrokes",
            Session::Scroll | Session::LargeScroll | Session::ToolScroll => "scroll",
            Session::Startup | Session::Open | Session::Search | Session::FindInFiles => "done",
        };
        let samples: Vec<String> = self.samples_us.iter().map(u64::to_string).collect();
        format!(
            r#"{{"event":"{event}","samples_us":[{}],"missed":{}}}"#,
            samples.join(","),
            self.missed
        )
    }
}

/// Runs at the start of a frame: dispatches the next change, which the same frame then paints,
/// and asks for the next frame.
fn step(
    driver: Rc<RefCell<Driver>>,
    editor: Entity<Editor>,
    initial_chars: usize,
    window: &mut Window,
    cx: &mut App,
) {
    let next = driver.borrow_mut().next();
    match next {
        Step::Wait => {}
        Step::Type(c) => {
            driver.borrow_mut().pending = Some(Instant::now());
            std::thread::sleep(injected_delay());
            window.dispatch_keystroke(keystroke(c), cx);
        }
        Step::Scroll => {
            let start = Instant::now();
            std::thread::sleep(injected_delay());
            let moved = editor.update(cx, |editor, cx| {
                let before = editor.scroll_top();
                let delta = f64::from(editor.layout().metrics.line_height) * SCROLL_LINES;
                editor.scroll_by(delta, cx);
                editor.scroll_top() != before
            });
            let mut driver = driver.borrow_mut();
            if moved {
                driver.pending = Some(start);
            } else {
                driver.scrolled_to_end = true;
            }
        }
        Step::Done => {
            let driver = driver.borrow();
            if driver.session == Session::LargeType
                && editor.read(cx).buffer().len_chars() != initial_chars + KEYSTROKES
            {
                emit(
                    r#"{"event":"error","message":"large-file keystrokes did not reach the editor"}"#,
                );
                return;
            }
            if driver.session != Session::Open {
                emit(&driver.report());
            }
            if matches!(driver.session, Session::ToolType | Session::ToolScroll) {
                tool_workload::finish(window, cx);
                return;
            }
            emit(r#"{"event":"end"}"#);
            return;
        }
    }
    window.on_next_frame(move |window, cx| step(driver, editor, initial_chars, window, cx));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sessions_parse_from_their_names() {
        assert_eq!(Session::parse("startup"), Some(Session::Startup));
        assert_eq!(Session::parse("open"), Some(Session::Open));
        assert_eq!(Session::parse("type"), Some(Session::Type));
        assert_eq!(Session::parse("scroll"), Some(Session::Scroll));
        assert_eq!(Session::parse("tool_type"), Some(Session::ToolType));
        assert_eq!(Session::parse("tool_scroll"), Some(Session::ToolScroll));
        assert_eq!(Session::parse("Type"), None);
        assert_eq!(Session::parse(""), None);
    }

    #[test]
    fn the_typed_text_has_the_set_length_and_new_lines() {
        let text: String = typed_text().collect();
        assert_eq!(text.chars().count(), KEYSTROKES);
        assert!(text.contains('\n'));
        assert!(text.starts_with(SNIPPET));
    }

    #[test]
    fn keystrokes_carry_the_typed_char() {
        assert_eq!(keystroke('a').key, "a");
        assert_eq!(keystroke(' ').key, "space");
        assert_eq!(keystroke('\n').key, "enter");
        assert_eq!(keystroke('(').key_char.as_deref(), Some("("));
    }

    #[test]
    fn a_session_waits_for_the_first_colors_then_types_every_char() {
        let mut driver = Driver::new(Session::Type);
        assert_eq!(driver.next(), Step::Wait);
        driver.painted(Painted { highlighted: true });
        assert!(driver.samples_us.is_empty(), "nothing was pending");
        for c in typed_text() {
            assert_eq!(driver.next(), Step::Type(c));
            driver.pending = Some(Instant::now());
            driver.painted(Painted { highlighted: true });
        }
        assert_eq!(driver.next(), Step::Done);
        assert_eq!(driver.samples_us.len(), KEYSTROKES);
        assert_eq!(driver.missed, 0);
        assert!(
            driver
                .report()
                .starts_with(r#"{"event":"keystrokes","samples_us":["#)
        );
    }

    #[test]
    fn large_sessions_start_without_colors_and_stop_at_the_sample_limit() {
        let plain = || Painted { highlighted: false };
        let mut typing = Driver::new(Session::LargeType);
        assert_eq!(typing.next(), Step::Wait);
        typing.painted(plain());
        for _ in 0..KEYSTROKES {
            assert_eq!(typing.next(), Step::Type('x'));
        }
        assert_eq!(typing.next(), Step::Done);
        let mut scroll = Driver::new(Session::LargeScroll);
        scroll.painted(plain());
        for i in 0..1_000 {
            assert_eq!(scroll.next(), Step::Scroll);
            scroll.pending = Some(Instant::now());
            if i != 12 {
                scroll.painted(plain());
            }
        }
        assert_eq!(scroll.next(), Step::Done);
        assert_eq!(scroll.samples_us.len(), 999);
        assert_eq!(scroll.missed, 1);
    }

    #[test]
    fn a_change_that_paints_no_frame_is_counted_as_missed() {
        let mut driver = Driver::new(Session::Scroll);
        driver.painted(Painted { highlighted: true });
        assert_eq!(driver.next(), Step::Scroll);
        driver.pending = Some(Instant::now());
        assert_eq!(driver.next(), Step::Scroll);
        assert_eq!(driver.missed, 1);
        assert!(driver.samples_us.is_empty());
        driver.scrolled_to_end = true;
        assert_eq!(driver.next(), Step::Done);
        assert!(driver.report().ends_with(r#""samples_us":[],"missed":1}"#));
    }
}

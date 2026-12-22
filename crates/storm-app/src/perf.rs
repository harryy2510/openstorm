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

mod idle;
#[cfg(test)]
pub(crate) mod isolation;
mod large;
mod projects;
mod scroll_cpu;
#[cfg(feature = "scroll-work")]
mod scroll_work;
mod search;
mod tool_workload;
#[cfg(feature = "type-trace")]
mod type_trace;
mod typing;

pub use crate::problems::packaged::run_packaged_lint;
pub(crate) use idle::Startup;
pub use projects::run_projects;
pub(crate) use search::watch;
pub(crate) use search::worker::{Observer, Scan};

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
    /// Type with a running Node command and a Git worktree watching file changes.
    ToolType,
    /// Scroll the same workload with the side-by-side diff visible.
    ToolScroll,
    /// Type or scroll in a large plain-text fixture.
    Large,
    /// Exercise the debugger in the extracted Mac release.
    PackagedDebug,
}

impl Session {
    pub fn parse(name: &str) -> Option<Self> {
        match name {
            "large" => Some(Self::Large),
            "packaged_debug" => Some(Self::PackagedDebug),
            "startup" => Some(Self::Startup),
            "open" => Some(Self::Open),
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
        #[cfg(test)]
        if let Some(session) = isolation::SESSION.get() {
            return Some(session);
        }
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
    // A closed pipe means the harness has gone; there is nobody left to tell.
    try_emit(json).ok();
}

fn try_emit(json: &str) -> std::io::Result<()> {
    let mut out = std::io::stdout().lock();
    writeln!(out, "{MARK}{json}")?;
    out.flush()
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
    if !flag.swap(true, Ordering::Relaxed) {
        phase(name);
    }
}

/// The main window's first render started: phase `render1`.
pub(crate) fn on_render(startup: &Startup) {
    static DONE: AtomicBool = AtomicBool::new(false);
    #[cfg(test)]
    isolation::track(|events| events.renders += 1);
    startup.rendered();
    phase_once(&DONE, "render1");
}

/// Count the callback independently of the render that built this canvas.
pub(crate) fn paint_marker(startup: Startup) -> impl IntoElement {
    static DONE: AtomicBool = AtomicBool::new(false);
    #[cfg(test)]
    isolation::track(|events| events.markers += 1);
    canvas(
        |_, _, _| {},
        move |_, _, _, _| {
            #[cfg(test)]
            isolation::track(|events| events.paints += 1);
            startup.painted();
            phase_once(&DONE, "paint1");
        },
    )
    .absolute()
}

/// Called as a main window opens, before its first frame. In the startup session, reports the
/// end of the first frame: the start of the second one, so it may be late by one refresh but
/// never early.
pub(crate) fn on_window_open(window: &mut Window) -> Option<Startup> {
    let startup = Startup::new(Session::from_env(), || {
        #[cfg(test)]
        if let Some(session) = isolation::SESSION.get() {
            assert_eq!(session, Session::Startup, "search read the idle flag");
            isolation::track(|events| events.flags += 1);
            return Some("1".into());
        }
        std::env::var("OPENSTORM_PERF_IDLE_FOCUS").ok()
    })?;
    // A reopened window must never start a second reader on the same pipe.
    let already_claimed = || {
        #[cfg(test)]
        if isolation::SESSION.get().is_some() {
            return false;
        }
        static CLAIMED: AtomicBool = AtomicBool::new(false);
        CLAIMED.swap(true, Ordering::Relaxed)
    };
    if matches!(startup, Startup::Observe(_)) && already_claimed() {
        return Some(Startup::Ordinary);
    }
    emit(r#"{"event":"phase","phase":"window"}"#);
    let first = startup.clone();
    window.on_next_frame(move |window, _| {
        emit(r#"{"event":"phase","phase":"frame1"}"#);
        window.on_next_frame(move |window, cx| first.first_frame(window, cx));
    });
    Some(startup)
}

/// Starts `session` in the window that opened. Called once the first window has opened.
pub fn run(session: Session, handle: WindowHandle<MainWindow>, cx: &mut App) {
    match session {
        Session::Startup => return,
        Session::Large => return large::run(handle, cx),
        Session::PackagedDebug => return crate::debug_panel::packaged::run(handle, cx),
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
    editor.update(cx, |editor, cx| {
        #[cfg(feature = "scroll-work")]
        if let Some(trace) = &driver.borrow().trace {
            trace.attach(editor);
        }
        attach(editor, &driver);
        cx.notify();
    });
    handle
        .update(cx, |_, window, _| {
            window.on_next_frame(move |window, cx| step(driver, editor, window, cx));
        })
        .ok();
}

fn attach(editor: &mut Editor, driver: &Rc<RefCell<Driver>>) {
    let probe = driver.clone();
    editor.set_paint_probe(Some(Rc::new(move |painted| {
        probe.borrow_mut().painted(painted);
    })));
    if matches!(driver.borrow().session, Session::Type | Session::ToolType) {
        let probe = driver.clone();
        editor.set_view_probe(Rc::new(move |view| {
            probe.borrow_mut().view(view, Instant::now);
        }));
    }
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
    cpu: Option<scroll_cpu::Recorder>,
    #[cfg(feature = "type-trace")]
    typing: Option<type_trace::Trace>,
    #[cfg(feature = "scroll-work")]
    trace: Option<scroll_work::Trace>,
    #[cfg(all(feature = "scroll-work", test))]
    paint_time: Option<Instant>,
    session: Session,
    highlighted: bool,
    text: Vec<char>,
    typed: usize,
    scrolled_to_end: bool,
    /// When the change being timed was dispatched.
    pending: Option<Instant>,
    key: Option<typing::Key>,
    #[cfg(test)]
    views: Vec<storm_editor::PaintedView>,
    samples_us: Vec<u64>,
    /// Changes that painted no frame before the next one was dispatched.
    missed: usize,
}

impl Driver {
    fn new(session: Session) -> Self {
        let enabled = || std::env::var("OPENSTORM_SCROLL_CPU").as_deref() == Ok("1");
        Self::with_cpu_flag(session, enabled)
    }

    fn with_cpu_flag(session: Session, enabled: impl FnOnce() -> bool) -> Self {
        Self {
            cpu: scroll_cpu::Recorder::new(Some(session), enabled),
            #[cfg(feature = "scroll-work")]
            trace: scroll_work::Trace::from_env(session),
            #[cfg(feature = "type-trace")]
            typing: type_trace::Trace::from_env(session),
            #[cfg(all(feature = "scroll-work", test))]
            paint_time: None,
            session,
            highlighted: false,
            text: typed_text().collect(),
            typed: 0,
            scrolled_to_end: false,
            pending: None,
            key: None,
            #[cfg(test)]
            views: Vec::new(),
            samples_us: Vec::new(),
            missed: 0,
        }
    }

    /// The editor finished painting a frame.
    fn painted(&mut self, painted: Painted) {
        if painted.highlighted && !self.highlighted {
            self.highlighted = true;
            emit(r#"{"event":"first_highlight"}"#);
        }
        // Typing also requires the successful, focused view of the edit.
        if matches!(self.session, Session::Type | Session::ToolType) {
            return;
        }
        if let Some(start) = self.pending.take() {
            let elapsed = match &mut self.cpu {
                Some(cpu) => cpu.paint(start),
                #[cfg(all(feature = "scroll-work", test))]
                None => self.paint_time.unwrap_or_else(Instant::now) - start,
                #[cfg(not(all(feature = "scroll-work", test)))]
                None => start.elapsed(),
            };
            #[cfg(feature = "scroll-work")]
            if let Some(trace) = &mut self.trace {
                trace.finish(Some(elapsed));
            }
            let us = u64::try_from(elapsed.as_micros()).unwrap_or(u64::MAX);
            self.samples_us.push(us);
        }
    }

    fn next(&mut self) -> Step {
        if !self.highlighted {
            return Step::Wait;
        }
        self.key = None;
        if self.pending.take().is_some() {
            if let Some(cpu) = &mut self.cpu {
                cpu.miss();
            }
            #[cfg(feature = "scroll-work")]
            if let Some(trace) = &mut self.trace {
                trace.finish(None);
            }
            self.missed += 1;
        }
        match self.session {
            Session::Startup | Session::Open | Session::Search | Session::FindInFiles => Step::Done,
            Session::Large | Session::PackagedDebug => Step::Done,
            Session::Type | Session::ToolType => match self.text.get(self.typed) {
                Some(&c) => {
                    self.typed += 1;
                    Step::Type(c)
                }
                None => Step::Done,
            },
            Session::Scroll | Session::ToolScroll if self.scrolled_to_end => Step::Done,
            Session::Scroll | Session::ToolScroll => Step::Scroll,
        }
    }

    fn write_cpu(&mut self, cx: &App) -> bool {
        let Some(cpu) = self.cpu.take() else {
            return false;
        };
        cpu.write(cx, self.report());
        true
    }

    fn report(&self) -> String {
        let event = match self.session {
            Session::Large | Session::PackagedDebug => "done",
            Session::Type | Session::ToolType => "keystrokes",
            Session::Scroll | Session::ToolScroll => "scroll",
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

fn scroll(driver: &RefCell<Driver>, editor: &Entity<Editor>, cx: &mut App, delay: impl FnOnce()) {
    let start = match &mut driver.borrow_mut().cpu {
        Some(cpu) => cpu.begin(),
        None => Instant::now(),
    };
    delay();
    let moved = editor.update(cx, |editor, cx| {
        let before = editor.scroll_top();
        #[cfg(feature = "scroll-work")]
        if let Some(trace) = &mut driver.borrow_mut().trace {
            trace.begin(editor.layout().visible_lines());
        }
        let delta = f64::from(editor.layout().metrics.line_height) * SCROLL_LINES;
        editor.scroll_by(delta, cx);
        #[cfg(feature = "scroll-work")]
        if let Some(trace) = &mut driver.borrow_mut().trace {
            let after = editor.layout().visible_lines();
            trace.moved(after, editor.scroll_top() != before);
        }
        editor.scroll_top() != before
    });
    let mut driver = driver.borrow_mut();
    if moved {
        driver.pending = Some(start);
    } else {
        driver.scrolled_to_end = true;
    }
}

/// Runs at the start of a frame: dispatches the next change, which the same frame then paints,
/// and asks for the next frame.
fn step(driver: Rc<RefCell<Driver>>, editor: Entity<Editor>, window: &mut Window, cx: &mut App) {
    let next = driver.borrow_mut().next();
    match next {
        Step::Wait => {}
        Step::Type(c) => typing::dispatch(&driver, &editor, c, window, cx),
        Step::Scroll => scroll(
            &driver,
            &editor,
            cx,
            || std::thread::sleep(injected_delay()),
        ),
        Step::Done => {
            #[cfg(feature = "type-trace")]
            if type_trace::write(&mut driver.borrow_mut(), cx) {
                return;
            }
            #[cfg(feature = "scroll-work")]
            let trace = driver.borrow_mut().trace.take();
            #[cfg(feature = "scroll-work")]
            if let Some(trace) = trace {
                let report = driver.borrow().report();
                trace.write(cx, report);
                // The writer sends the terminal events after persisting the evidence.
                return;
            }
            if driver.borrow_mut().write_cpu(cx) {
                return;
            }
            let driver = driver.borrow();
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
    window.on_next_frame(move |window, cx| step(driver, editor, window, cx));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sessions_parse_from_their_names() {
        assert_eq!(Session::parse("startup"), Some(Session::Startup));
        assert_eq!(Session::parse("large"), Some(Session::Large));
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
        for (i, c) in typed_text().enumerate() {
            assert_eq!(driver.next(), Step::Type(c));
            let version = i as u64;
            driver.expect_key(Some((version, i)), c);
            driver.pending = Some(Instant::now());
            driver.confirm_key(true, Some((version + 1, i + 1)));
            driver.painted(Painted { highlighted: true });
            assert_eq!(driver.samples_us.len(), i);
            driver.view(typing::frame(version + 1, i + 1, c), Instant::now);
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

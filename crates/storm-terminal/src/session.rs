use std::io;
use std::path::Path;
use std::process::ExitStatus;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};

use alacritty_terminal::event::{Event, EventListener, WindowSize};
use alacritty_terminal::event_loop::{EventLoop, EventLoopSender, Msg};
use alacritty_terminal::grid::{Dimensions, Scroll};
use alacritty_terminal::index::{Column, Point, Side};
use alacritty_terminal::selection::{Selection, SelectionType};
use alacritty_terminal::sync::FairMutex;
use alacritty_terminal::term::cell::Cell;
use alacritty_terminal::term::color::Colors;
use alacritty_terminal::term::{Config, Osc52, RenderableCursor, Term, viewport_to_point};
use alacritty_terminal::tty::{Options, Shell};
use async_channel::{Receiver, Sender, bounded};

use crate::input::Key;

#[cfg(unix)]
mod shutdown;
#[cfg(unix)]
use shutdown::SessionPty;

pub(crate) const HISTORY_LINES: usize = 10_000;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct Size {
    pub rows: u16,
    pub columns: u16,
    pub cell_width: u16,
    pub cell_height: u16,
}

impl From<Size> for WindowSize {
    fn from(size: Size) -> Self {
        Self {
            num_lines: size.rows,
            num_cols: size.columns,
            cell_width: size.cell_width,
            cell_height: size.cell_height,
        }
    }
}

impl Dimensions for Size {
    fn total_lines(&self) -> usize {
        self.screen_lines()
    }

    fn screen_lines(&self) -> usize {
        self.rows.into()
    }

    fn columns(&self) -> usize {
        self.columns.into()
    }
}

#[derive(Default)]
struct ShellExit {
    status: OnceLock<ExitStatus>,
    pending: AtomicBool,
}

#[derive(Clone)]
struct TerminalEvents(Sender<Event>, Arc<ShellExit>);

impl EventListener for TerminalEvents {
    fn send_event(&self, event: Event) {
        // Publish before trying to wake the view. If the queue is full, an
        // existing event will drive a drain that checks this session's exit.
        // Never evict queued PTY replies to make room for an exit.
        match &event {
            Event::ChildExit(status) => {
                let _ = self.1.status.set(*status);
                self.1.pending.store(true, Ordering::SeqCst);
            }
            Event::Exit => self.1.pending.store(true, Ordering::SeqCst),
            _ => {}
        }
        let _ = self.0.try_send(event);
    }
}

const KEY_LIMIT: usize = 64;
const KEY_BYTES: usize = 4096;

struct Output {
    sender: EventLoopSender,
    #[cfg(test)]
    capture: OnceLock<Sender<Vec<u8>>>,
}

impl Output {
    fn write(&self, input: Vec<u8>) {
        #[cfg(test)]
        if let Some(capture) = self.capture.get() {
            capture.try_send(input).unwrap();
            return;
        }
        let _ = self.sender.send(Msg::Input(input.into()));
    }
}

pub(crate) struct Session {
    term: Arc<FairMutex<Term<TerminalEvents>>>,
    output: Arc<Output>,
    keys: Sender<Key>,
    pending: Arc<AtomicUsize>,
    exit: Arc<ShellExit>,
    #[cfg(test)]
    listener: TerminalEvents,
    #[cfg(unix)]
    _shutdown: shutdown::Close,
}

pub(crate) struct VisibleCell {
    pub point: Point,
    pub cell: Cell,
    pub selected: bool,
}

pub(crate) struct Screen {
    pub cells: Vec<VisibleCell>,
    pub cursor: RenderableCursor,
    pub display_offset: usize,
    pub colors: Colors,
    #[cfg(test)]
    pub mode: alacritty_terminal::term::TermMode,
}

impl Session {
    pub fn login(root: &Path, size: Size) -> io::Result<(Self, Receiver<Event>)> {
        let shell = std::env::var("SHELL")
            .ok()
            .filter(|shell| !shell.is_empty())
            .map(|shell| Shell::new(shell, vec!["-l".into()]));
        Self::open(root, size, shell)
    }

    pub fn headless(root: &Path, size: Size) -> io::Result<(Self, Receiver<Event>)> {
        #[cfg(not(test))]
        let args = vec![];
        #[cfg(test)]
        let args = vec!["-c".into(), "read line; printf 'FINAL\\n'; exit 37".into()];
        Self::open(root, size, Some(Shell::new("/bin/sh".into(), args)))
    }

    pub fn visible_text(&self) -> Option<String> {
        let term = self.term.try_lock_unfair()?;
        let first = -(term.grid().display_offset() as i32);
        let last = first + term.screen_lines() as i32 - 1;
        let start = Point::new(alacritty_terminal::index::Line(first), Column(0));
        let end = Point::new(
            alacritty_terminal::index::Line(last),
            Column(term.columns() - 1),
        );
        Some(term.bounds_to_string(start, end))
    }

    fn open(root: &Path, size: Size, shell: Option<Shell>) -> io::Result<(Self, Receiver<Event>)> {
        if !root.metadata()?.is_dir() {
            return Err(io::Error::new(
                io::ErrorKind::NotADirectory,
                "terminal working directory",
            ));
        }
        let options = Options {
            shell,
            working_directory: Some(root.to_path_buf()),
            drain_on_exit: true,
            env: [
                ("TERM".into(), "xterm-256color".into()),
                ("COLORTERM".into(), "truecolor".into()),
            ]
            .into(),
        };
        #[cfg(not(unix))]
        let pty = alacritty_terminal::tty::new(&options, size.into(), 0)?;
        #[cfg(unix)]
        let (pty, shutdown) = SessionPty::open(&options, size.into())?;
        let (events, receiver) = bounded(32);
        let exit = Arc::new(ShellExit::default());
        let events = TerminalEvents(events, exit.clone());
        let config = Config {
            scrolling_history: HISTORY_LINES,
            osc52: Osc52::Disabled,
            ..Config::default()
        };
        let term = Arc::new(FairMutex::new(Term::new(config, &size, events.clone())));
        #[cfg(test)]
        let listener = events.clone();
        let event_loop = EventLoop::new(term.clone(), events, pty, options.drain_on_exit, false)?;
        let output = Arc::new(Output {
            sender: event_loop.channel(),
            #[cfg(test)]
            capture: OnceLock::new(),
        });
        let (keys, queue) = bounded::<Key>(KEY_LIMIT);
        let pending = Arc::new(AtomicUsize::new(0));
        // Park off GPUI when the PTY owns the grid. Idle input must not keep
        // the reader or its terminal alive, even with an exited tab still open.
        let grid = Arc::downgrade(&term);
        let writer = Arc::downgrade(&output);
        let count = pending.clone();
        std::thread::Builder::new()
            .name("terminal-input".into())
            .spawn(move || {
                while let Ok(key) = queue.recv_blocking() {
                    let Some(grid) = grid.upgrade() else {
                        break;
                    };
                    let mode = {
                        let mut term = grid.lock();
                        if queue.is_closed() {
                            break;
                        }
                        term.scroll_display(Scroll::Bottom);
                        *term.mode()
                    };
                    let Some(output) = writer.upgrade() else {
                        break;
                    };
                    output.write(key.encode(mode));
                    count.fetch_sub(1, Ordering::Release);
                }
            })?;
        // The handle owns the returned loop and PTY once the reader finishes.
        // Detach here on the opening worker so the UI never drops that result.
        drop(event_loop.spawn());
        Ok((
            Self {
                term,
                output,
                keys,
                pending,
                exit,
                #[cfg(test)]
                listener,
                #[cfg(unix)]
                _shutdown: shutdown,
            },
            receiver,
        ))
    }

    pub fn take_exit_message(&self) -> Option<String> {
        if !self.exit.pending.swap(false, Ordering::SeqCst) {
            return None;
        }
        Some(match self.exit.status.get() {
            Some(status) => format!("Shell exited ({status})"),
            None => "Shell exited".into(),
        })
    }

    pub fn screen(&self) -> Option<Screen> {
        let term = self.term.try_lock_unfair()?;
        let content = term.renderable_content();
        let cells = content
            .display_iter
            .map(|indexed| VisibleCell {
                point: indexed.point,
                cell: indexed.cell.clone(),
                selected: content.selection.is_some_and(|selection| {
                    selection.contains_cell(&indexed, content.cursor.point, content.cursor.shape)
                }),
            })
            .collect();
        Some(Screen {
            cells,
            cursor: content.cursor,
            display_offset: content.display_offset,
            colors: *content.colors,
            #[cfg(test)]
            mode: content.mode,
        })
    }

    pub fn resize(&self, size: Size) -> bool {
        let Some(mut term) = self.term.try_lock_unfair() else {
            return false;
        };
        term.resize(size);
        let _ = self.output.sender.send(Msg::Resize(size.into()));
        true
    }

    pub fn key(&self, key: Key) -> bool {
        // The foreground is the sole producer. Include the in-flight write
        // in the count so a newly unlocked grid cannot let later text pass it.
        let pending = self.pending.load(Ordering::Acquire);
        if pending == 0
            && let Some(mut term) = self.term.try_lock_unfair()
        {
            term.scroll_display(Scroll::Bottom);
            let mode = *term.mode();
            drop(term);
            self.write(key.encode(mode));
            return true;
        }
        if pending >= KEY_LIMIT || matches!(&key, Key::Bytes(bytes) if bytes.len() > KEY_BYTES) {
            return false;
        }
        self.pending.fetch_add(1, Ordering::Relaxed);
        if self.keys.try_send(key).is_err() {
            self.pending.fetch_sub(1, Ordering::Relaxed);
            return false;
        }
        true
    }

    pub fn paste(&self, text: String) -> bool {
        if self.pending.load(Ordering::Acquire) != 0 {
            return false;
        }
        let mode = {
            let Some(mut term) = self.term.try_lock_unfair() else {
                return false;
            };
            term.scroll_display(Scroll::Bottom);
            *term.mode()
        };
        self.write(crate::input::paste(text, mode));
        true
    }

    pub fn write(&self, input: Vec<u8>) {
        self.output.write(input);
    }

    pub fn scroll(&self, scroll: Scroll) {
        if let Some(mut term) = self.term.try_lock_unfair() {
            term.scroll_display(scroll);
        }
    }

    pub fn select(&self, row: usize, column: usize, side: Side, extend: bool) {
        let Some(mut term) = self.term.try_lock_unfair() else {
            return;
        };
        let point = viewport_to_point(
            term.grid().display_offset(),
            Point::new(
                row.min(term.screen_lines() - 1),
                Column(column.min(term.columns() - 1)),
            ),
        );
        if let Some(selection) = term.selection.as_mut().filter(|_| extend) {
            selection.update(point, side);
        } else {
            term.selection = Some(Selection::new(SelectionType::Simple, point, side));
        }
    }

    pub fn selected_text(&self) -> Option<String> {
        self.term.try_lock_unfair()?.selection_to_string()
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        // Queue first. Dropping _shutdown then leaves a readable EOF even if
        // the reader has not registered yet or the poll notification failed.
        self.keys.close();
        let _ = self.output.sender.send(Msg::Shutdown);
    }
}

#[cfg(test)]
mod tests {
    use std::thread;
    use std::time::{Duration, Instant};

    use alacritty_terminal::index::Line;
    use alacritty_terminal::vte::ansi::{Color, NamedColor};

    use super::*;

    #[cfg(unix)]
    mod exit;
    #[cfg(unix)]
    mod paste;

    pub(super) const INITIAL: Size = Size {
        rows: 8,
        columns: 60,
        cell_width: 8,
        cell_height: 16,
    };

    pub(super) fn await_condition(expected: &str, mut test: impl FnMut() -> bool) {
        let end = Instant::now() + Duration::from_secs(8);
        while !test() {
            assert!(Instant::now() < end, "timed out waiting for {expected}");
            thread::sleep(Duration::from_millis(5));
        }
    }

    fn open() -> (Session, Receiver<Event>) {
        Session::open(
            Path::new("/"),
            INITIAL,
            Some(Shell::new("/bin/sh".into(), vec![])),
        )
        .unwrap()
    }

    fn grid_text(session: &Session) -> Option<String> {
        let term = session.term.try_lock_unfair()?;
        Some(term.bounds_to_string(
            Point::new(Line(0), Column(0)),
            Point::new(Line(7), Column(59)),
        ))
    }

    #[test]
    fn shell_output_appears_in_the_grid_with_ansi_color() {
        let (session, _events) = open();
        session.write(b"printf '\\033[31m\\122ED\\033[0m\\n'; pwd\n".to_vec());
        await_condition("colored output and working directory", || {
            session.screen().is_some_and(|screen| {
                screen
                    .cells
                    .iter()
                    .any(|cell| cell.cell.c == 'R' && cell.cell.fg == Color::Named(NamedColor::Red))
            }) && grid_text(&session)
                .is_some_and(|text| text.lines().any(|line| line.trim() == "/"))
        });
    }

    #[test]
    fn resizing_reaches_the_pty_and_scrollback_is_bounded() {
        let (session, _events) = open();
        await_condition("terminal resize", || {
            session.resize(Size {
                rows: 7,
                columns: 50,
                ..INITIAL
            })
        });
        session.write(b"stty size; n=0; while [ $n -lt 10050 ]; do printf 'line %s\\n' \"$n\"; n=$((n+1)); done\n".to_vec());
        await_condition("bounded scrollback", || {
            let Some(term) = session.term.try_lock_unfair() else {
                return false;
            };
            term.history_size() == HISTORY_LINES
                && term
                    .bounds_to_string(
                        Point::new(Line(0), Column(0)),
                        Point::new(Line(6), Column(49)),
                    )
                    .contains("line 10049")
        });
        assert_eq!(session.term.lock().grid().columns(), 50);
        assert_eq!(session.term.lock().grid().screen_lines(), 7);
        session.write(b"stty size\n".to_vec());
        await_condition("updated PTY size", || {
            session.term.try_lock_unfair().is_some_and(|term| {
                term.bounds_to_string(
                    Point::new(Line(0), Column(0)),
                    Point::new(Line(6), Column(49)),
                )
                .lines()
                .any(|line| line.trim() == "7 50")
            })
        });
    }

    #[cfg(unix)]
    #[test]
    fn exited_reader_releases_its_pty_while_the_tab_is_open() {
        let shell = Shell::new("/bin/sh".into(), vec!["-c".into(), "exit 37".into()]);
        let (session, events) = Session::open(Path::new("/"), INITIAL, Some(shell)).unwrap();
        await_condition("shell status", || {
            let Ok(Event::ChildExit(status)) = events.try_recv() else {
                return false;
            };
            assert_eq!(status.code(), Some(37));
            true
        });
        await_condition("reader to release its terminal", || {
            Arc::strong_count(&session.term) == 1
        });
    }

    #[test]
    fn dropping_the_session_releases_the_reader() {
        let (session, _events) = open();
        let term = Arc::downgrade(&session.term);
        drop(session);
        await_condition("reader release", || term.upgrade().is_none());
    }

    #[cfg(unix)]
    #[test]
    fn closing_a_terminal_releases_a_shell_that_ignores_hangup() {
        // A prompt can land between the PTY's input echo and the first line of output.
        // Pass the script as an argument so only the child can produce the READY line.
        let script = "trap '' HUP; printf 'READY\\n'; read ignored; exit";
        let shell = Shell::new("/bin/sh".into(), vec!["-c".into(), script.into()]);
        let (session, _events) = Session::open(Path::new("/"), INITIAL, Some(shell)).unwrap();
        await_condition("shell to install the HUP trap and print READY", || {
            grid_text(&session).is_some_and(|text| text.lines().any(|line| line.trim() == "READY"))
        });
        let term = Arc::downgrade(&session.term);
        drop(session);
        await_condition("release after HUP", || term.upgrade().is_none());
    }
}

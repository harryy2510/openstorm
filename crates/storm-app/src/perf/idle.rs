//! One opt-in startup measurement. Only the harness decides when to sample.

use std::cell::Cell;
use std::io::{self, BufRead, Read as _};
use std::rc::Rc;

use gpui_kit::{App, AppContext as _, AsyncApp, EntityId, Render, Window, WindowHandle};

use super::{MainWindow, Session, emit, try_emit};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Startup {
    Ordinary,
    Observe,
}

impl Startup {
    pub(super) fn new(
        session: Option<Session>,
        flag: impl FnOnce() -> Option<String>,
    ) -> Option<Self> {
        if session != Some(Session::Startup) {
            return None;
        }
        Some(if flag().as_deref() == Some("1") {
            Self::Observe
        } else {
            Self::Ordinary
        })
    }

    fn announce(self, write: impl FnOnce(&str), observe: impl FnOnce()) {
        match self {
            Self::Ordinary => write(r#"{"event":"first_frame"}"#),
            Self::Observe => {
                write(r#"{"event":"first_frame","idle_focus":true}"#);
                observe();
            }
        }
    }

    pub(super) fn first_frame(self, window: &mut Window, cx: &mut App) {
        self.announce(emit, || {
            let Some(root) = window.root::<MainWindow>().flatten() else {
                emit(r#"{"event":"error","message":"startup window missing"}"#);
                return;
            };
            let probe = Probe {
                handle: WindowHandle::new(window.window_handle().window_id()),
                root: root.entity_id(),
                empty: MainWindow::is_launcher,
                lost: Rc::new(Cell::new(false)),
            };
            cx.spawn(async move |cx| {
                let read = |expected: &'static str| {
                    cx.background_spawn(async move { command(io::stdin().lock(), expected) })
                };
                if let Err(error) = probe.sample(cx, read, try_emit).await {
                    eprintln!("openstorm: idle focus: {error}");
                    emit(r#"{"event":"error","message":"idle focus handshake failed"}"#);
                }
            })
            .detach();
        });
    }
}

fn command(input: impl BufRead, expected: &str) -> io::Result<()> {
    let mut line = String::new();
    input.take(16).read_line(&mut line)?;
    if line.is_empty() {
        return Err(io::ErrorKind::UnexpectedEof.into());
    }
    let body = line
        .strip_suffix('\n')
        .map(|s| s.strip_suffix('\r').unwrap_or(s));
    if body != Some(expected) {
        return Err(io::Error::other(format!("expected {expected}")));
    }
    Ok(())
}

// Neither the typed handle nor the root ID keeps a closed window alive.
struct Probe<V> {
    handle: WindowHandle<V>,
    root: EntityId,
    empty: fn(&V) -> bool,
    lost: Rc<Cell<bool>>,
}

impl<V: Render + 'static> Probe<V> {
    async fn sample<F: Future<Output = io::Result<()>>>(
        &self,
        cx: &AsyncApp,
        mut read: impl FnMut(&'static str) -> F,
        mut write: impl FnMut(&str) -> io::Result<()>,
    ) -> io::Result<()> {
        read("begin").await?;
        let (start, observer) = cx
            .update(|cx| {
                self.handle.update(cx, |view, window, cx| {
                    if cx.entity_id() != self.root || !(self.empty)(view) {
                        return Err(io::Error::other("startup window replaced"));
                    }
                    let lost = self.lost.clone();
                    let observer = cx.observe_window_activation(window, move |_, window, _| {
                        if !window.is_window_active() {
                            lost.set(true);
                        }
                    });
                    Ok((window.is_window_active(), observer))
                })
            })
            .map_err(io::Error::other)??;

        // Arm the blocking read before acknowledging begin. The observer only
        // latches loss, even if the user switches back before the next command.
        let finish = read("finish");
        let begin = format!(r#"{{"event":"idle_begin","active_at_start":{start}}}"#);
        write(&begin)?;
        finish.await?;
        let active = cx.update(|cx| {
            self.handle
                .update(cx, |view, window, cx| {
                    cx.entity_id() == self.root && (self.empty)(view) && window.is_window_active()
                })
                .unwrap_or(false)
        });
        let throughout = start && !self.lost.get() && active;
        drop(observer);
        write(&format!(
            r#"{{"event":"idle_finish","active_throughout":{throughout}}}"#
        ))
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::future::poll_fn;

    use futures::channel::oneshot;
    use gpui_kit::{Empty, Task, TestAppContext};

    use super::*;

    fn activate(cx: &mut TestAppContext, handle: WindowHandle<Empty>) {
        handle.update(cx, |_, w, _| w.activate_window()).unwrap();
        cx.run_until_parked();
        assert_eq!(cx.update(|cx| handle.is_active(cx)), Some(true));
    }

    struct Sample {
        input: oneshot::Sender<&'static [u8]>,
        task: Task<io::Result<()>>,
        replies: Rc<RefCell<Vec<String>>>,
        polls: Rc<Cell<usize>>,
        lost: Rc<Cell<bool>>,
    }

    impl Sample {
        fn begin(cx: &mut TestAppContext, handle: WindowHandle<Empty>) -> Self {
            let probe = Probe {
                handle,
                root: handle.entity(cx).unwrap().entity_id(),
                empty: |_| true,
                lost: Rc::new(Cell::new(false)),
            };
            let lost = probe.lost.clone();
            let replies = Rc::new(RefCell::new(Vec::new()));
            let output = replies.clone();
            let polls = Rc::new(Cell::new(0));
            let count = polls.clone();
            let (input, finish) = oneshot::channel::<&'static [u8]>();
            let task = cx.spawn(move |cx| async move {
                let mut next = Some(finish);
                let mut first = true;
                let read = move |expected: &'static str| {
                    let wait = if first { None } else { next.take() };
                    first = false;
                    async move {
                        let bytes = match wait {
                            None => &b"begin\n"[..],
                            Some(rx) => rx.await.unwrap(),
                        };
                        command(bytes, expected)
                    }
                };
                let write = |line: &str| {
                    output.borrow_mut().push(line.to_owned());
                    Ok(())
                };
                let mut sample = std::pin::pin!(probe.sample(&cx, read, write));
                poll_fn(|cx| {
                    count.set(count.get() + 1);
                    sample.as_mut().poll(cx)
                })
                .await
            });
            cx.run_until_parked();
            assert_eq!(replies.borrow().len(), 1);
            // The test, the probe and the registered activation callback.
            assert_eq!(Rc::strong_count(&lost), 3);
            Self {
                input,
                task,
                replies,
                polls,
                lost,
            }
        }

        async fn end(self, line: &'static [u8], success: bool) -> Vec<String> {
            self.input.send(line).unwrap();
            assert_eq!(self.task.await.is_ok(), success);
            assert_eq!(Rc::strong_count(&self.lost), 1, "observer leaked");
            self.replies.take()
        }
    }

    #[gpui_kit::test]
    async fn idle_activation_history(cx: &mut TestAppContext) {
        let target = cx.add_window(|_, _| Empty);
        let other = cx.add_window(|_, _| Empty);
        for (start, switches, throughout) in [
            (true, &[][..], true),
            (false, &[target][..], false),
            (true, &[other][..], false),
            (true, &[other, target][..], false),
        ] {
            activate(cx, if start { target } else { other });
            let sample = Sample::begin(cx, target);
            for &window in switches {
                activate(cx, window);
            }
            assert_eq!(
                sample.end(b"finish\n", true).await,
                [
                    format!(r#"{{"event":"idle_begin","active_at_start":{start}}}"#),
                    format!(r#"{{"event":"idle_finish","active_throughout":{throughout}}}"#),
                ]
            );
        }
    }

    #[gpui_kit::test]
    async fn idle_window_lifetime(cx: &mut TestAppContext) {
        let target = cx.add_window(|_, _| Empty);
        activate(cx, target);
        for line in [&b""[..], b"begin\n", b"finish", b"\xff\n"] {
            let replies = Sample::begin(cx, target).end(line, false).await;
            let begin = r#"{"event":"idle_begin","active_at_start":true}"#;
            assert_eq!(replies, [begin]);
        }
        let sample = Sample::begin(cx, target);
        target
            .update(cx, |_, window, cx| {
                window.replace_root(cx, |_, _| Empty);
            })
            .unwrap();
        assert_eq!(cx.update(|cx| target.is_active(cx)), Some(true));
        let rejected = r#"{"event":"idle_finish","active_throughout":false}"#;
        assert_eq!(sample.end(b"finish\n", true).await[1], rejected);

        let other = cx.add_window(|_, _| Empty);
        activate(cx, target);
        let sample = Sample::begin(cx, target);
        target.update(cx, |_, w, _| w.remove_window()).unwrap();
        activate(cx, other);
        assert_eq!(cx.update(|cx| target.is_active(cx)), None);
        assert_eq!(sample.end(b"finish\n", true).await[1], rejected);

        let probe = Probe {
            handle: other,
            root: other.entity(cx).unwrap().entity_id(),
            empty: |_| true,
            lost: Rc::new(Cell::new(false)),
        };
        let line = &b"finish\n"[..];
        let reversed = |expected: &'static str| std::future::ready(command(line, expected));
        let result = probe
            .sample(&cx.to_async(), reversed, |_| panic!("unexpected reply"))
            .await;
        assert!(result.is_err());
        assert_eq!(Rc::strong_count(&probe.lost), 1);
    }

    #[gpui_kit::test]
    async fn idle_quiet_interval(cx: &mut TestAppContext) {
        let target = cx.add_window(|_, _| Empty);
        let other = cx.add_window(|_, _| Empty);
        activate(cx, target);
        let sample = Sample::begin(cx, target);
        let polls = sample.polls.get();
        for window in [target, other, target] {
            activate(cx, window);
            let frames = target
                .update(cx, |_, w, cx| w.simulate_next_frame(cx))
                .unwrap();
            let dispatcher = cx.background_executor.dispatcher().as_test().unwrap();
            assert_eq!(frames, 0);
            assert!(!dispatcher.advance_clock_to_next_timer());
            assert_eq!(sample.polls.get() - polls, 0);
            assert_eq!(sample.replies.borrow().len() - 1, 0);
        }
        assert!(sample.lost.get());
        assert_eq!(sample.end(b"finish\r\n", true).await.len(), 2);
    }

    #[test]
    fn ordinary_startup() {
        for flag in [None, Some("0"), Some("true"), Some("01")] {
            let read = || flag.map(str::to_owned);
            let startup = Startup::new(Some(Session::Startup), read).unwrap();
            let mut line = String::new();
            startup.announce(|event| line.push_str(event), || panic!("reader"));
            assert_eq!(line, r#"{"event":"first_frame"}"#);
        }
        for session in [None, Session::parse("projects"), Some(Session::Open)] {
            assert_eq!(Startup::new(session, || panic!("read idle flag")), None);
        }
        let enabled = || Some("1".into());
        let startup = Startup::new(Some(Session::Startup), enabled).unwrap();
        let mut line = String::new();
        let mut readers = 0;
        startup.announce(|event| line.push_str(event), || readers += 1);
        assert_eq!(line, r#"{"event":"first_frame","idle_focus":true}"#);
        assert_eq!(readers, 1);
    }
}

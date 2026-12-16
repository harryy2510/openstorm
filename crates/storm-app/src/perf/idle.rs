//! One opt-in startup measurement. Only the harness decides when to sample.

use std::cell::Cell;
use std::io::{self, BufRead, Write as _};
use std::rc::Rc;

use gpui_kit::{App, AppContext as _, AsyncApp, EntityId, Render, Window, WindowHandle};
use serde_json::Value;

use super::{MainWindow, Session, emit, try_emit};

#[cfg(feature = "idle-journal")]
mod journal;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Counts {
    renders: u64,
    paints: u64,
    pending_polls: u64,
    activations: u64,
}

fn record(counts: Option<Counts>) -> String {
    match counts {
        Some(Counts {
            renders,
            paints,
            pending_polls,
            activations,
        }) => format!(
            "idle_activity renders={renders} paints={paints} \
             pending_polls={pending_polls} activations={activations}"
        ),
        None => "idle_activity unavailable".into(),
    }
}

// Keep only known labels and literal booleans. The full snapshot can contain
// titles and other private state. Never forward it to the logging task.
fn frame_source(snapshot: &Value, id: u64) -> String {
    let unknown = " frame_source=unknown";
    let Some([window]) = snapshot["windows"].as_array().map(Vec::as_slice) else {
        return unknown.into();
    };
    if window["id"].as_u64() != Some(id) || window.get("updating").is_some() {
        return unknown.into();
    }
    let source = &window["platform"]["frame_source"];
    let flag = |name: &str| match source[name].as_bool() {
        Some(true) => "true",
        Some(false) => "false",
        None => "unknown",
    };
    let attached = flag("attached");
    match source["kind"].as_str() {
        Some("CADisplayLink") => format!(
            " frame_source=CADisplayLink attached={attached} active={} paused={} woken={}",
            flag("active"),
            flag("paused"),
            flag("woken")
        ),
        Some("CVDisplayLink") => format!(" frame_source=CVDisplayLink attached={attached}"),
        _ => unknown.into(),
    }
}

#[cfg(test)]
thread_local! {
    static FRAME_READS: Cell<usize> = const { Cell::new(0) };
}

fn read_frame_source(cx: &App, id: u64) -> String {
    let snapshot = cx.debug_state();
    #[cfg(test)]
    {
        FRAME_READS.set(FRAME_READS.get() + 1);
        let window = &snapshot["windows"][0];
        assert_eq!(window["id"].as_u64(), Some(id));
        assert!(window.get("updating").is_none());
    }
    frame_source(&snapshot, id)
}

// One slot on the observed launcher. Each hook checks it at call time,
// including a marker built before begin or discarded without painting.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Activity(Rc<Cell<Option<Counts>>>);

impl Activity {
    fn arm(&self) -> Armed {
        self.0.set(Some(Counts::default()));
        Armed {
            activity: self.clone(),
        }
    }

    fn increment(&self, counter: impl FnOnce(&mut Counts) -> &mut u64) {
        if let Some(mut counts) = self.0.get() {
            let value = counter(&mut counts);
            *value = value.saturating_add(1);
            self.0.set(Some(counts));
        }
    }
}

struct Armed {
    activity: Activity,
}

impl Armed {
    async fn wait_finish(&self, finish: impl Future<Output = io::Result<()>>) -> io::Result<()> {
        // Exclude the initial registration and the poll delivering finish.
        // Forward the executor's waker unchanged. Never request another poll.
        let mut finish = std::pin::pin!(finish);
        let mut registered = false;
        std::future::poll_fn(|cx| {
            let result = finish.as_mut().poll(cx);
            if result.is_pending() {
                if registered {
                    self.activity.increment(|counts| &mut counts.pending_polls);
                }
                registered = true;
            }
            result
        })
        .await
    }
}

impl Drop for Armed {
    fn drop(&mut self) {
        self.activity.0.set(None);
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Startup {
    Ordinary,
    Observe(Activity),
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
            Self::Observe(Activity::default())
        } else {
            Self::Ordinary
        })
    }

    fn announce(&self, write: impl FnOnce(&str), observe: impl FnOnce()) {
        match self {
            Self::Ordinary => write(r#"{"event":"first_frame"}"#),
            Self::Observe(_) => {
                write(r#"{"event":"first_frame","idle_focus":true}"#);
                observe();
            }
        }
    }

    pub(super) fn rendered(&self) {
        if let Self::Observe(activity) = self {
            activity.increment(|counts| &mut counts.renders);
        }
    }

    pub(super) fn painted(&self) {
        if let Self::Observe(activity) = self {
            activity.increment(|counts| &mut counts.paints);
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
                launcher: launcher_activity,
                lost: Rc::new(Cell::new(false)),
            };
            cx.spawn(async move |cx| {
                let read = |expected: &'static str| {
                    #[cfg(test)]
                    if super::isolation::SESSION.get().is_some() {
                        return cx.background_spawn(super::isolation::input(expected));
                    }
                    cx.background_spawn(async move { command(io::stdin().lock(), expected) })
                };
                let log = |line: String| async move {
                    let _ = writeln!(io::stderr().lock(), "{line}");
                };
                if let Err(error) = probe.sample(cx, read, try_emit, log).await {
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

fn launcher_activity(view: &MainWindow) -> Option<Activity> {
    match &view.startup {
        Some(Startup::Observe(activity)) if view.is_launcher() => Some(activity.clone()),
        _ => None,
    }
}

// Neither the typed handle nor the root ID keeps a closed window alive.
struct Probe<V> {
    handle: WindowHandle<V>,
    root: EntityId,
    launcher: fn(&V) -> Option<Activity>,
    lost: Rc<Cell<bool>>,
}

impl<V: Render + 'static> Probe<V> {
    async fn sample<F, L>(
        &self,
        cx: &AsyncApp,
        mut read: impl FnMut(&'static str) -> F,
        mut write: impl FnMut(&str) -> io::Result<()>,
        log: impl FnOnce(String) -> L + Send + 'static,
    ) -> io::Result<()>
    where
        F: Future<Output = io::Result<()>>,
        L: Future<Output = ()> + Send + 'static,
    {
        read("begin").await?;
        let (start, observer, armed) = cx
            .update(|cx| {
                self.handle.update(cx, |view, window, cx| {
                    if cx.entity_id() != self.root {
                        return Err(io::Error::other("startup window replaced"));
                    }
                    let activity = (self.launcher)(view)
                        .ok_or_else(|| io::Error::other("startup launcher missing"))?;
                    let lost = self.lost.clone();
                    let callbacks = activity.clone();
                    #[cfg(test)]
                    super::isolation::track(|events| events.observers += 1);
                    let observer = cx.observe_window_activation(window, move |_, window, _| {
                        #[cfg(test)]
                        super::isolation::track(|events| events.activations += 1);
                        callbacks.increment(|counts| &mut counts.activations);
                        if !window.is_window_active() {
                            lost.set(true);
                        }
                    });
                    Ok((window.is_window_active(), observer, activity.arm()))
                })
            })
            .map_err(io::Error::other)??;

        #[cfg(feature = "idle-journal")]
        let journal = cx.update(|cx| journal::Capture::begin(cx, self.handle.window_id()));

        // Arm the blocking read before acknowledging begin. The observer
        // latches loss, even if the user switches back before the next command.
        let finish = read("finish");
        let begin = format!(r#"{{"event":"idle_begin","active_at_start":{start}}}"#);
        write(&begin)?;
        armed.wait_finish(finish).await?;
        let (active, line) = cx.update(|cx| {
            let result = self.handle.update(cx, |view, window, cx| {
                if cx.entity_id() != self.root || (self.launcher)(view).is_none() {
                    return None;
                }
                Some((window.is_window_active(), armed.activity.0.get()))
            });
            drop(armed);
            drop(observer);
            let (active, counts) = result.ok().flatten().unwrap_or((false, None));
            let mut line = record(counts);
            #[cfg(feature = "idle-journal")]
            let suffix = journal.finish(counts.is_some());
            // During handle.update GPUI only reports the window as updating.
            // Keep the root check and the snapshot in the same foreground turn.
            if counts.is_some()
                && let [only] = cx.windows().as_slice()
                && only.window_id() == self.handle.window_id()
            {
                line.push_str(&read_frame_source(cx, only.window_id().as_u64()));
            }
            #[cfg(feature = "idle-journal")]
            line.push_str(&suffix);
            (active, line)
        });
        let throughout = start && !self.lost.get() && active;
        cx.background_spawn(async move { log(line).await }).await;
        write(&format!(
            r#"{{"event":"idle_finish","active_throughout":{throughout}}}"#
        ))
    }
}

#[cfg(test)]
mod tests {
    use std::future::poll_fn;
    use std::sync::{Arc, Mutex};

    use futures::channel::oneshot;
    use gpui_kit::{Empty, Task, TestAppContext};

    use super::*;

    fn activate<V: Render + 'static>(cx: &mut TestAppContext, handle: WindowHandle<V>) {
        handle.update(cx, |_, w, _| w.activate_window()).unwrap();
        cx.run_until_parked();
        assert_eq!(cx.update(|cx| handle.is_active(cx)), Some(true));
    }

    type Records = Arc<Mutex<Vec<(usize, String)>>>;

    fn assert_record(records: Records, expected: &str) {
        // Exactly one stderr record, with only the begin reply sent so far.
        let records = records.lock().unwrap();
        assert_eq!(records.len(), 1);
        let (before, line) = &records[0];
        assert_eq!(*before, 1);
        #[cfg(feature = "idle-journal")]
        let line = {
            let (prefix, suffix) = line.split_once(" journal_complete=").unwrap();
            let complete = !expected.ends_with(" unavailable");
            assert!(suffix.starts_with(&format!("{complete} skip_coverage=retained_only ")));
            prefix
        };
        assert_eq!(line, expected);
    }

    struct Sample {
        input: oneshot::Sender<&'static [u8]>,
        writing: oneshot::Receiver<()>,
        release: oneshot::Sender<()>,
        task: Task<io::Result<()>>,
        replies: Arc<Mutex<Vec<String>>>,
        records: Records,
        polls: Rc<Cell<usize>>,
        waker: Rc<std::cell::OnceCell<std::task::Waker>>,
        lost: Rc<Cell<bool>>,
    }

    impl Sample {
        fn begin(cx: &mut TestAppContext, handle: WindowHandle<Empty>) -> Self {
            Self::start(cx, handle, |_| Some(Activity::default()))
        }

        fn start<V: Render + 'static>(
            cx: &mut TestAppContext,
            handle: WindowHandle<V>,
            launcher: fn(&V) -> Option<Activity>,
        ) -> Self {
            let probe = Probe {
                handle,
                root: handle.entity(cx).unwrap().entity_id(),
                launcher,
                lost: Rc::new(Cell::new(false)),
            };
            let lost = probe.lost.clone();
            let replies = Arc::new(Mutex::new(Vec::new()));
            let output = replies.clone();
            let sent = replies.clone();
            let executor = cx.background_executor.clone();
            let (started, writing) = oneshot::channel();
            let (release, wait) = oneshot::channel();
            let records = Arc::new(Mutex::new(Vec::new()));
            let stderr = records.clone();
            let polls = Rc::new(Cell::new(0));
            let count = polls.clone();
            let waker = Rc::new(std::cell::OnceCell::new());
            let initial = waker.clone();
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
                    output.lock().unwrap().push(line.to_owned());
                    Ok(())
                };
                let log = move |line: String| async move {
                    assert!(!executor.is_main_thread());
                    let _ = started.send(());
                    wait.await.unwrap();
                    let before = sent.lock().unwrap().len();
                    stderr.lock().unwrap().push((before, line));
                };
                let mut sample = std::pin::pin!(probe.sample(&cx, read, write, log));
                poll_fn(|cx| {
                    initial.get_or_init(|| cx.waker().clone());
                    count.set(count.get() + 1);
                    sample.as_mut().poll(cx)
                })
                .await
            });
            cx.run_until_parked();
            assert_eq!(replies.lock().unwrap().len(), 1);
            assert!(records.lock().unwrap().is_empty());
            // The test, the probe and the registered activation callback.
            assert_eq!(Rc::strong_count(&lost), 3);
            Self {
                input,
                writing,
                release,
                task,
                replies,
                records,
                polls,
                waker,
                lost,
            }
        }

        async fn end(self, line: &'static [u8], success: bool) -> Vec<String> {
            self.input.send(line).unwrap();
            self.release.send(()).unwrap();
            assert_eq!(self.task.await.is_ok(), success);
            assert_eq!(Rc::strong_count(&self.lost), 1, "observer leaked");
            assert_eq!(self.records.lock().unwrap().len(), usize::from(success));
            std::mem::take(&mut *self.replies.lock().unwrap())
        }
    }

    #[cfg(feature = "idle-journal")]
    #[gpui_kit::test]
    async fn idle_journal_lifetime(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let (target, _) = launcher(cx);
        let (other, _) = launcher(cx);
        activate(cx, target);
        for abort in [&b""[..], b"bad\n"] {
            let sample = Sample::start(cx, target, launcher_activity);
            assert_eq!(journal::LIVE.get(), 1);
            sample.end(abort, false).await;
            assert_eq!(journal::LIVE.get(), 0);
        }

        redraw(cx, target);
        let mut sample = Sample::start(cx, target, launcher_activity);
        let polls = sample.polls.get();
        cx.run_until_parked();
        let dispatcher = cx.background_executor.dispatcher().as_test().unwrap();
        assert!(!dispatcher.advance_clock_to_next_timer());
        assert_eq!(sample.polls.get(), polls);
        assert!(sample.records.lock().unwrap().is_empty());
        assert_eq!(sample.replies.lock().unwrap().len(), 1);
        target
            .update(cx, |_, w, cx| {
                assert_eq!(w.simulate_next_frame(cx), 0);
                let root = cx.entity_id();
                w.on_next_frame(move |_, cx| cx.notify(root));
                assert_eq!(w.simulate_next_frame(cx), 1);
            })
            .unwrap();
        cx.run_until_parked();
        redraw(cx, other);
        sample.input.send(b"finish\n").unwrap();
        cx.run_until_parked();
        assert_eq!(sample.writing.try_recv().unwrap(), Some(()));
        assert_eq!(journal::LIVE.get(), 0);
        redraw(cx, target);
        sample.release.send(()).unwrap();
        sample.task.await.unwrap();
        let records = sample.records.lock().unwrap();
        assert_eq!(records.len(), 1);
        assert!(records[0].1.contains(" journal_complete=true "));
        assert!(records[0].1.ends_with(" draws=1 presents=0 lost=0"));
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
            launcher: |_| Some(Activity::default()),
            lost: Rc::new(Cell::new(false)),
        };
        let line = &b"finish\n"[..];
        let reversed = |expected: &'static str| std::future::ready(command(line, expected));
        let result = probe
            .sample(
                &cx.to_async(),
                reversed,
                |_| panic!("unexpected reply"),
                |_| async { panic!("unexpected record") },
            )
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
        check_quiet(cx, target, other, sample).await;

        cx.update(crate::init);
        let (target, activity) = launcher(cx);
        let (other, _) = launcher(cx);
        activate(cx, target);
        let sample = Sample::start(cx, target, launcher_activity);
        assert_eq!(activity.0.get(), Some(Counts::default()));
        check_quiet(cx, target, other, sample).await;
        assert!(activity.0.get().is_none());
    }

    async fn check_quiet<V: Render + 'static>(
        cx: &mut TestAppContext,
        target: WindowHandle<V>,
        other: WindowHandle<V>,
        sample: Sample,
    ) {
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
            assert_eq!(sample.replies.lock().unwrap().len() - 1, 0);
            assert!(sample.records.lock().unwrap().is_empty());
        }
        assert!(sample.lost.get());
        assert_eq!(sample.end(b"finish\r\n", true).await.len(), 2);
    }

    fn launcher(cx: &mut TestAppContext) -> (WindowHandle<MainWindow>, Activity) {
        let startup = Startup::new(Some(Session::Startup), || Some("1".into()));
        let target = cx.add_window(|w, cx| MainWindow::new(None, None, startup, w, cx));
        cx.run_until_parked();
        let activity = target.read_with(cx, |v, _| launcher_activity(v)).unwrap();
        (target, activity.unwrap())
    }

    fn redraw(cx: &mut TestAppContext, handle: WindowHandle<MainWindow>) {
        handle.update(cx, |_, _, cx| cx.notify()).unwrap();
        cx.run_until_parked();
    }

    #[gpui_kit::test]
    async fn idle_launcher_activity(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let (target, activity) = launcher(cx);
        let (other, _) = launcher(cx);
        redraw(cx, target);
        assert!(activity.0.get().is_none());

        let rest = Sample::start(cx, target, launcher_activity);
        cx.run_until_parked();
        let records = rest.records.clone();
        rest.end(b"finish\n", true).await;
        assert_record(
            records,
            "idle_activity renders=0 paints=0 pending_polls=0 activations=0",
        );

        let sample = Sample::start(cx, target, launcher_activity);
        redraw(cx, other);
        assert_eq!(activity.0.get(), Some(Counts::default()));
        for n in 1..=3 {
            redraw(cx, target);
            let expected = Counts {
                renders: n,
                paints: n,
                ..Counts::default()
            };
            assert_eq!(activity.0.get(), Some(expected));
        }
        target
            .update(cx, |view, window, cx| {
                let _unpainted = view.render(window, cx);
            })
            .unwrap();
        let records = sample.records.clone();
        sample.end(b"finish\n", true).await;
        redraw(cx, target);
        assert!(activity.0.get().is_none());
        assert_record(
            records,
            "idle_activity renders=4 paints=3 pending_polls=0 activations=0",
        );
    }

    #[gpui_kit::test]
    async fn idle_focus_activity(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let (target, activity) = launcher(cx);
        let (other, _) = launcher(cx);
        activate(cx, target);
        let sample = Sample::start(cx, target, launcher_activity);
        let initial = sample.polls.get();
        for n in 1..=3 {
            sample.waker.get().unwrap().wake_by_ref();
            cx.run_until_parked();
            assert_eq!(sample.polls.get() - initial, n);
            let counts = activity.0.get().unwrap();
            assert_eq!(counts.pending_polls, n as u64);
            assert_eq!(counts.activations, 0);
        }

        activate(cx, other);
        assert_eq!(activity.0.get().unwrap().activations, 1);
        activate(cx, target);
        let counts = activity.0.get().unwrap();
        assert_eq!(counts.activations, 2);
        assert_eq!(counts.pending_polls, 3);
        assert!(sample.records.lock().unwrap().is_empty());
        let records = sample.records.clone();
        let replies = sample.end(b"finish\n", true).await;
        let rejected = r#"{"event":"idle_finish","active_throughout":false}"#;
        assert_eq!(replies[1], rejected);
        assert_record(
            records,
            &format!(
                "idle_activity renders={} paints={} pending_polls=3 activations=2",
                counts.renders, counts.paints
            ),
        );
    }

    #[gpui_kit::test]
    async fn idle_activity_lifetime(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let (target, activity) = launcher(cx);
        for line in [&b""[..], b"bad\n", b"finish\n"] {
            let sample = Sample::start(cx, target, launcher_activity);
            redraw(cx, target);
            assert!(activity.0.get().is_some());
            sample.end(line, line == b"finish\n").await;
            assert!(activity.0.get().is_none());
        }

        let probe = Probe {
            handle: target,
            root: target.entity(cx).unwrap().entity_id(),
            launcher: launcher_activity,
            lost: Rc::new(Cell::new(false)),
        };
        let result = probe
            .sample(
                &cx.to_async(),
                |_| std::future::ready(Ok(())),
                |_| Err(io::ErrorKind::BrokenPipe.into()),
                |_| async { panic!("record after failed begin") },
            )
            .await;
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::BrokenPipe);
        assert!(activity.0.get().is_none());

        for close in [false, true] {
            let (handle, slot) = launcher(cx);
            let sample = Sample::start(cx, handle, launcher_activity);
            redraw(cx, handle);
            handle
                .update(cx, |_, window, cx| {
                    if close {
                        window.remove_window();
                    } else {
                        window.replace_root(cx, |w, cx| {
                            let startup = Some(Startup::Observe(Activity::default()));
                            MainWindow::new(None, None, startup, w, cx)
                        });
                    }
                })
                .unwrap();
            let records = sample.records.clone();
            let replies = sample.end(b"finish\n", true).await;
            assert_record(records, "idle_activity unavailable");
            let rejected = r#"{"event":"idle_finish","active_throughout":false}"#;
            assert_eq!(replies[1], rejected);
            assert!(slot.0.get().is_none());
        }

        for session in [None, Some(Session::Startup), Some(Session::Open)] {
            let startup = Startup::new(session, || None);
            let ordinary = cx.add_window(|w, cx| MainWindow::new(None, None, startup, w, cx));
            redraw(cx, ordinary);
            let slot = ordinary.read_with(cx, |v, _| launcher_activity(v)).unwrap();
            assert!(slot.is_none());
        }
    }

    #[gpui_kit::test]
    async fn idle_activity_log(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let (target, activity) = launcher(cx);
        let (other, _) = launcher(cx);
        activate(cx, target);
        let mut sample = Sample::start(cx, target, launcher_activity);
        redraw(cx, target);
        assert!(sample.records.lock().unwrap().is_empty());
        sample.input.send(b"finish\n").unwrap();
        cx.run_until_parked();
        assert_eq!(sample.writing.try_recv().unwrap(), Some(()));
        assert!(activity.0.get().is_none());
        assert_eq!(Rc::strong_count(&sample.lost), 2, "observer still active");

        // A stalled log must allow input and drawing without extending the sample.
        activate(cx, other);
        redraw(cx, target);
        assert!(!sample.lost.get());
        assert!(activity.0.get().is_none());
        assert!(sample.records.lock().unwrap().is_empty());
        assert_eq!(sample.replies.lock().unwrap().len(), 1);
        sample.release.send(()).unwrap();
        sample.task.await.unwrap();
        let replies = sample.replies.lock().unwrap();
        assert_eq!(replies.len(), 2);
        assert!(replies[0].starts_with(r#"{"event":"idle_begin","#));
        assert_record(
            sample.records,
            "idle_activity renders=1 paints=1 pending_polls=0 activations=0",
        );
        assert!(replies[1].starts_with(r#"{"event":"idle_finish","#));

        let max = Counts {
            renders: u64::MAX,
            paints: u64::MAX,
            pending_polls: u64::MAX,
            activations: u64::MAX,
        };
        let line = record(Some(max));
        let (launcher, focus) = line.split_once(" pending_polls=").unwrap();
        assert!(launcher.len() < 80);
        assert!(focus.len() < 56);
        let expected = "idle_activity renders=18446744073709551615 paints=18446744073709551615 \
                        pending_polls=18446744073709551615 activations=18446744073709551615";
        assert_eq!(line, expected);
        assert!(!line.contains('\n'));
    }

    #[test]
    fn idle_frame_source() {
        use serde_json::json;

        let snapshot = |source: Value| {
            json!({"windows": [{
                "id": 4231, "title": "private", "active": true,
                "platform": {"frame_source": source, "renderer": "private"}
            }]})
        };
        let ca = snapshot(json!({
            "kind": "CADisplayLink", "attached": true, "active": false,
            "paused": true, "woken": false, "extra": "private"
        }));
        assert_eq!(
            frame_source(&ca, 4231),
            " frame_source=CADisplayLink attached=true active=false paused=true woken=false"
        );
        let partial = snapshot(json!({
            "kind": "CADisplayLink", "attached": 0, "paused": "false", "woken": null
        }));
        assert_eq!(
            frame_source(&partial, 4231),
            " frame_source=CADisplayLink attached=unknown active=unknown paused=unknown woken=unknown"
        );
        for attached in [true, false] {
            let cv = snapshot(json!({
                "kind": "CVDisplayLink", "attached": attached, "display_id": 99,
                "active": true, "paused": false, "woken": true
            }));
            assert_eq!(
                frame_source(&cv, 4231),
                format!(" frame_source=CVDisplayLink attached={attached}")
            );
        }
        let missing = snapshot(json!({"kind": "CVDisplayLink"}));
        assert_eq!(
            frame_source(&missing, 4231),
            " frame_source=CVDisplayLink attached=unknown"
        );
        let mut updating = ca.clone();
        updating["windows"][0]["updating"] = json!(true);
        let mut wrong_type = ca.clone();
        wrong_type["windows"][0]["id"] = json!("4231");
        let unknown = " frame_source=unknown";
        assert_eq!(frame_source(&ca, 42), unknown);
        for invalid in [
            updating,
            wrong_type,
            json!({}),
            json!({"windows": [ca["windows"][0], ca["windows"][0]]}),
            snapshot(json!({"kind": 7})),
            snapshot(json!({"kind": "private\n".repeat(8192)})),
            snapshot(Value::Null),
        ] {
            assert_eq!(frame_source(&invalid, 4231), unknown);
        }
        let max = Counts {
            renders: u64::MAX,
            paints: u64::MAX,
            pending_polls: u64::MAX,
            activations: u64::MAX,
        };
        let line = record(Some(max)) + &frame_source(&partial, 4231);
        assert!(line.len() < 256);
        assert!(!line.contains('\n'));
    }

    #[gpui_kit::test]
    async fn idle_frame_lifetime(cx: &mut TestAppContext) {
        FRAME_READS.set(0);
        cx.update(crate::init);
        let startup = Some(Startup::Ordinary);
        let ordinary = cx.add_window(|w, cx| MainWindow::new(None, None, startup, w, cx));
        ordinary
            .update(cx, |_, w, cx| Startup::Ordinary.first_frame(w, cx))
            .unwrap();
        cx.run_until_parked();
        assert_eq!(FRAME_READS.get(), 0);
        let (target, activity) = launcher(cx);
        ordinary.update(cx, |_, w, _| w.remove_window()).unwrap();
        activate(cx, target);
        for line in [&b""[..], b"bad\n", b"finish"] {
            let sample = Sample::start(cx, target, launcher_activity);
            sample.end(line, false).await;
            assert_eq!(FRAME_READS.get(), 0);
        }
        let sample = Sample::start(cx, target, launcher_activity);
        assert!(activity.0.get().is_some());
        assert_eq!(FRAME_READS.get(), 0);
        let records = sample.records.clone();
        sample.end(b"finish\n", true).await;
        assert!(activity.0.get().is_none());
        assert_eq!(FRAME_READS.get(), 1);
        // The test platform supplies no native frame source.
        assert_record(
            records,
            "idle_activity renders=0 paints=0 pending_polls=0 activations=0 frame_source=unknown",
        );

        let sample = Sample::start(cx, target, launcher_activity);
        let extra = cx.add_window(|_, _| Empty);
        sample.end(b"finish\n", true).await;
        assert_eq!(FRAME_READS.get(), 1);
        extra.update(cx, |_, w, _| w.remove_window()).unwrap();

        let sample = Sample::start(cx, target, launcher_activity);
        target
            .update(cx, |_, w, cx| {
                w.replace_root(cx, |w, cx| {
                    let startup = Some(Startup::Observe(Activity::default()));
                    MainWindow::new(None, None, startup, w, cx)
                });
            })
            .unwrap();
        sample.end(b"finish\n", true).await;
        assert_eq!(FRAME_READS.get(), 1);

        let sample = Sample::start(cx, target, launcher_activity);
        let _replacement = launcher(cx);
        target.update(cx, |_, w, _| w.remove_window()).unwrap();
        sample.end(b"finish\n", true).await;
        assert_eq!(FRAME_READS.get(), 1);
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

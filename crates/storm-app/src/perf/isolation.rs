//! Exercise the real window factory without changing process environment or reading stdin.

use std::cell::Cell;
use std::io;

use futures::channel::oneshot;
use gpui_kit::{Empty, TestAppContext};

use super::{Session, Startup};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Events {
    pub draws: usize,
    pub flags: usize,
    pub renders: usize,
    pub markers: usize,
    pub paints: usize,
    pub observers: usize,
    pub activations: usize,
}

thread_local! {
    pub(super) static SESSION: Cell<Option<Session>> = const { Cell::new(None) };
    static EVENTS: Cell<Events> = Cell::default();
    static FINISH: Cell<Option<oneshot::Receiver<()>>> = const { Cell::new(None) };
}

pub(crate) fn track(update: impl FnOnce(&mut Events)) {
    if SESSION.get().is_some() {
        let mut events = EVENTS.get();
        update(&mut events);
        EVENTS.set(events);
    }
}

pub(super) fn input(expected: &'static str) -> impl Future<Output = io::Result<()>> {
    assert_eq!(SESSION.get(), Some(Session::Startup));
    let wait = match expected {
        "begin" => None,
        "finish" => Some(FINISH.take().unwrap()),
        _ => panic!("unexpected command {expected}"),
    };
    async move {
        if let Some(wait) = wait {
            wait.await.unwrap();
        }
        Ok(())
    }
}

#[gpui_kit::test]
async fn idle_search_isolation(cx: &mut TestAppContext) {
    cx.update(crate::init);
    let other = cx.add_window(|_, _| Empty);
    for mode in [Session::Search, Session::FindInFiles, Session::Startup] {
        let project = tempfile::tempdir().unwrap();
        let startup = mode == Session::Startup;
        let root = (!startup).then(|| {
            std::fs::write(project.path().join("alpha.ts"), "NeedleToken").unwrap();
            project.path().to_path_buf()
        });
        let (finish, wait) = oneshot::channel();
        FINISH.set(Some(wait));
        EVENTS.set(Events::default());
        SESSION.set(Some(mode));
        let open = cx.update(|cx| crate::open(root, cx));
        cx.run_until_parked();
        let target = open.await.unwrap();
        target
            .update(cx, |view, window, _| {
                if startup {
                    assert!(matches!(view.startup, Some(Startup::Observe(_))));
                } else {
                    assert!(view.startup.is_none());
                    let (root, files) = view.perf_search_inputs().expect("index ready");
                    assert_eq!(root, project.path().canonicalize().unwrap());
                    assert_eq!(files.len(), 1);
                    assert_eq!(files[0].as_str(), "alpha.ts");
                }
                window.activate_window();
            })
            .unwrap();
        cx.run_until_parked();
        for _ in 0..2 {
            target
                .update(cx, |_, window, cx| window.simulate_next_frame(cx))
                .unwrap();
            cx.run_until_parked();
        }

        let before = EVENTS.get();
        assert!(before.draws > 0);
        target.update(cx, |_, _, cx| cx.notify()).unwrap();
        cx.run_until_parked();
        let after = EVENTS.get();
        assert!(after.draws > before.draws);
        other.update(cx, |_, w, _| w.activate_window()).unwrap();
        cx.run_until_parked();
        assert_eq!(cx.update(|cx| target.is_active(cx)), Some(false));
        let events = EVENTS.get();
        if startup {
            assert_eq!(events.flags, 1);
            assert_eq!(events.observers, 1);
            assert!(events.activations > after.activations);
            assert!(after.renders > before.renders);
            assert!(after.markers > before.markers);
            assert!(after.paints > before.paints);
            finish.send(()).unwrap();
            cx.run_until_parked();
        } else {
            assert_eq!(
                events,
                Events {
                    draws: events.draws,
                    ..Events::default()
                },
                "{mode:?}"
            );
        }
        SESSION.set(None);
        FINISH.set(None);
        target.update(cx, |_, w, _| w.remove_window()).unwrap();
        cx.run_until_parked();
    }
}

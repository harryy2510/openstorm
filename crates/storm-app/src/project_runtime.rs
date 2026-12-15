//! Project work follows window activation. A background window keeps its open
//! documents, but its indexes do not consume new file events until it returns.

use std::time::Duration;

use gpui_kit::{App, Context, Global, Subscription, Task};

use crate::MainWindow;

const LANGUAGE_GRACE: Duration = Duration::from_secs(5 * 60);
pub(super) const MAX_DEFERRED_FILE_EVENTS: usize = 8_192;

struct PressureMonitor {
    _warning: Subscription,
    #[cfg(target_os = "macos")]
    _native: NativePressure,
}

impl Global for PressureMonitor {}

pub(super) fn init(cx: &mut App) {
    if cx.has_global::<PressureMonitor>() {
        return;
    }
    let monitor = PressureMonitor {
        _warning: cx.on_memory_warning(on_memory_pressure),
        #[cfg(target_os = "macos")]
        _native: NativePressure::new(cx),
    };
    cx.set_global(monitor);
}

pub(super) fn on_memory_pressure(cx: &mut App) {
    for window in crate::open_windows(cx) {
        let _ = window.update(cx, |view, _, cx| view.shed_background_resources(cx));
    }
}

#[cfg(target_os = "macos")]
struct NativePressure {
    source: dispatch2::DispatchRetained<dispatch2::DispatchSource>,
    _receiver: Task<()>,
}

#[cfg(target_os = "macos")]
impl NativePressure {
    fn new(cx: &mut App) -> Self {
        use block2::RcBlock;
        use dispatch2::{
            _dispatch_source_type_memorypressure, DispatchObject as _, DispatchQueue,
            DispatchSource, dispatch_source_memorypressure_flags_t as Flags,
        };
        use futures::{StreamExt as _, channel::mpsc};

        let (sender, mut events) = mpsc::unbounded();
        let handler = RcBlock::new(move || {
            let _ = sender.unbounded_send(());
        });
        let mask =
            Flags::DISPATCH_MEMORYPRESSURE_WARN.0 | Flags::DISPATCH_MEMORYPRESSURE_CRITICAL.0;
        // SAFETY: The address is Apple's static memory-pressure source type. It takes handle
        // zero and a memory-pressure mask. Dispatch copies the block before activation and
        // runs it on the main queue. The block owns the sender it captures.
        #[expect(
            unsafe_code,
            reason = "dispatch2 0.3.1 only exposes this source through FFI"
        )]
        let source = unsafe {
            let source = DispatchSource::new(
                std::ptr::addr_of!(_dispatch_source_type_memorypressure).cast_mut(),
                0,
                mask as usize,
                Some(DispatchQueue::main()),
            );
            source.set_event_handler_with_block(RcBlock::as_ptr(&handler));
            source
        };
        let receiver = cx.spawn(async move |cx| {
            while events.next().await.is_some() {
                cx.update(on_memory_pressure);
            }
        });
        source.activate();
        Self {
            source,
            _receiver: receiver,
        }
    }
}

#[cfg(target_os = "macos")]
impl Drop for NativePressure {
    fn drop(&mut self) {
        self.source.cancel();
    }
}

pub(super) struct ProjectRuntime {
    pub(super) active: bool,
    idle_language: Option<Task<()>>,
    _activation: Subscription,
}

impl ProjectRuntime {
    pub(super) fn new(activation: Subscription) -> Self {
        Self {
            active: true,
            idle_language: None,
            _activation: activation,
        }
    }
}

impl MainWindow {
    pub(super) fn project_activation_changed(&mut self, active: bool, cx: &mut Context<Self>) {
        if self.runtime.active == active {
            return;
        }
        self.runtime.active = active;
        self.runtime.idle_language = None;
        if active {
            self.resume_project_search(cx);
            self.resume_project_analysis(cx);
            self.resume_project_language(cx);
            self.resume_problems(cx);
        } else {
            self.pause_project_search();
            self.pause_project_analysis();
            self.pause_problems();
            self.pause_project_find(cx);
            if self.language.has_work() {
                let timer = cx.background_executor().timer(LANGUAGE_GRACE);
                self.runtime.idle_language = Some(cx.spawn(async move |entity, cx| {
                    timer.await;
                    let _ = entity.update(cx, |view, cx| {
                        if !view.runtime.active {
                            view.suspend_project_language(cx);
                        }
                    });
                }));
            }
        }
    }

    pub(super) fn shed_background_resources(&mut self, cx: &mut Context<Self>) {
        if !self.runtime.active {
            self.runtime.idle_language = None;
            self.suspend_project_language(cx);
            self.evict_project_analysis(cx);
            self.evict_project_search(cx);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{fs, path::Path, sync::mpsc};

    use gpui_kit::TestAppContext;
    use storm_workspace::{ChangeKind, FileChange};

    use super::*;
    use crate::{AppWatcher, WatchRequest};

    #[gpui_kit::test]
    async fn closing_and_reopening_a_project_releases_its_watch(cx: &mut TestAppContext) {
        let project = crate::tests::temp_project("reopen-project");
        let root = project.canonicalize().unwrap();
        let (sender, requests) = mpsc::channel();
        cx.update(|cx| {
            crate::init(cx);
            cx.set_quit_mode(gpui_kit::QuitMode::Explicit);
            cx.set_global(AppWatcher(sender));
        });

        for _ in 0..3 {
            let open = cx.update(|cx| crate::open(Some(root.clone()), cx));
            cx.run_until_parked();
            let window = open.await.unwrap();
            let added = requests.try_recv().unwrap();
            assert!(matches!(added, WatchRequest::Add(path, true) if path == root));
            cx.update(|cx| assert_eq!(crate::open_windows(cx).len(), 1));

            window
                .update(cx, |_, window, _| window.remove_window())
                .unwrap();
            cx.run_until_parked();
            let removed = requests.try_recv().unwrap();
            assert!(matches!(removed, WatchRequest::Remove(path, true) if path == root));
            let extra = requests.try_recv();
            assert!(matches!(extra, Err(mpsc::TryRecvError::Empty)));
            cx.update(|cx| assert!(crate::open_windows(cx).is_empty()));
        }
        fs::remove_dir_all(project).unwrap();
    }

    #[gpui_kit::test]
    async fn five_projects_defer_background_indexes_and_rebuild_after_pressure(
        cx: &mut TestAppContext,
    ) {
        let project = crate::tests::temp_project("project-resources");
        let root = project.canonicalize().unwrap();
        cx.update(crate::init);
        let mut windows = Vec::new();
        for index in 0..5 {
            let folder = root.join(index.to_string());
            fs::create_dir(&folder).unwrap();
            fs::write(folder.join("original.ts"), "export const original = 1;").unwrap();
            let open = cx.update(|cx| crate::open(Some(folder.clone()), cx));
            cx.run_until_parked();
            let handle = open.await.unwrap();
            handle
                .update(cx, |view, window, cx| {
                    window.activate_window();
                    view.start_project_analysis(cx);
                })
                .unwrap();
            cx.run_until_parked();
            windows.push((folder, handle));
        }
        for (index, (folder, handle)) in windows.iter().enumerate() {
            handle
                .update(cx, |view, _, _| {
                    assert_eq!(view.runtime.active, index == 4);
                    assert!(view.file_facts(&folder.join("original.ts")).is_some());
                })
                .unwrap();
        }

        let (folder, first) = &windows[0];
        let added = folder.join("added.ts");
        fs::write(&added, "export const added = 2;").unwrap();
        cx.update(|cx| {
            crate::apply_changes(
                &[FileChange {
                    path: added.clone(),
                    kind: ChangeKind::Created,
                }],
                cx,
            );
        });
        cx.run_until_parked();
        first
            .update(cx, |view, _, _| {
                assert!(view.file_facts(&added).is_none());
                assert_eq!(view.project_find_inputs().unwrap().1.len(), 1);
            })
            .unwrap();
        first
            .update(cx, |_, window, _| window.activate_window())
            .unwrap();
        cx.run_until_parked();
        first
            .update(cx, |view, _, _| {
                assert!(view.file_facts(&added).is_some());
                assert_eq!(view.project_find_inputs().unwrap().1.len(), 2);
            })
            .unwrap();

        cx.update(on_memory_pressure);
        cx.run_until_parked();
        for (index, (folder, handle)) in windows.iter().enumerate() {
            handle
                .update(cx, |view, _, _| {
                    let focused = index == 0;
                    assert_eq!(
                        view.file_facts(&folder.join("original.ts")).is_some(),
                        focused
                    );
                    assert_eq!(
                        view.project_find_inputs().unwrap().1.len(),
                        if focused { 2 } else { 0 }
                    );
                })
                .unwrap();
        }
        let (_, last) = &windows[4];
        last.update(cx, |_, window, _| window.activate_window())
            .unwrap();
        cx.run_until_parked();
        last.update(cx, |view, _, _| {
            assert!(view.file_facts(&windows[4].0.join("original.ts")).is_some());
            let entries = view.project_find_inputs().unwrap().1;
            assert_eq!(entries.len(), 1);
            assert_eq!(entries[0].relative_path(), Path::new("original.ts"));
        })
        .unwrap();
        for (_, handle) in windows {
            handle
                .update(cx, |_, window, _| window.remove_window())
                .unwrap();
        }
        cx.run_until_parked();
        fs::remove_dir_all(project).unwrap();
    }
}

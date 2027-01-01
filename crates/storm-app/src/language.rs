use std::{
    collections::{BTreeMap, HashMap, VecDeque},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use gpui_kit::{App, AppContext as _, Context, Task};
use storm_buffer::{Rope, Snapshot};
use storm_lsp::{
    DocumentRequest, ProjectSession, StartupStop,
    lsp_types::{PositionEncodingKind, TextDocumentPositionParams, request::Request},
};

use crate::MainWindow;

const IO_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_SOURCE_BYTES: usize = 2 * 1024 * 1024;
const MAX_QUEUED_REQUESTS: usize = 8;

type Dispatch = Box<dyn FnOnce(&mut ProjectSession) -> Result<(), storm_lsp::Error> + Send>;

struct LanguageJob {
    path: PathBuf,
    source: Rope,
    retry_after_start: bool,
    cancelled: Box<dyn Fn() -> bool + Send>,
    dispatch: Dispatch,
}

enum BatchError {
    // Only jobs that have never been dispatched can cross a restart.
    Disconnected(VecDeque<LanguageJob>),
    Failed(storm_lsp::Error),
}

impl BatchError {
    fn disconnected(reused: bool, mut unsent: VecDeque<LanguageJob>) -> Self {
        if !reused {
            // A successful start gets one further recovery per unsent job.
            // New arrivals can have a different allowance from this tail.
            unsent.retain_mut(|job| std::mem::take(&mut job.retry_after_start));
        }
        // Forced sync can own no jobs while its caller queues a hover.
        // Decide whether to reopen only after merging that queue.
        Self::Disconnected(unsent)
    }
}

impl From<storm_lsp::Error> for BatchError {
    fn from(error: storm_lsp::Error) -> Self {
        Self::Failed(error)
    }
}

type Started<T> = Result<(DocumentRequest<T>, PositionEncodingKind), storm_lsp::Error>;

#[cfg(any(target_os = "macos", test))]
fn bundled_typescript(executable: &Path) -> Option<PathBuf> {
    let macos = executable.parent()?;
    let contents = macos.parent()?;
    let bundle = contents.parent()?;
    if macos.file_name()? != "MacOS"
        || contents.file_name()? != "Contents"
        || bundle.extension()? != "app"
    {
        return None;
    }
    let language_server = contents.join("Resources/typescript/lib/tsc");
    language_server.is_file().then_some(language_server)
}

fn typescript_executable() -> Option<PathBuf> {
    if let Some(executable) = std::env::var_os("OPENSTORM_TYPESCRIPT7") {
        return Some(PathBuf::from(executable));
    }
    #[cfg(target_os = "macos")]
    return bundled_typescript(&std::env::current_exe().ok()?);
    #[cfg(not(target_os = "macos"))]
    None
}

struct Configuration {
    root: PathBuf,
    executable: PathBuf,
}

/// One configured server for the whole project window. The owner editor sends
/// one snapshot per shared buffer, regardless of how many splits show it.
#[derive(Default)]
pub(super) struct ProjectLanguage {
    configuration: Option<Arc<Configuration>>,
    server: Option<ProjectSession>,
    running: Option<Task<()>>,
    versions: HashMap<PathBuf, u64>,
    pending: BTreeMap<PathBuf, Option<Snapshot>>,
    requests: VecDeque<LanguageJob>,
    stopped: Arc<AtomicBool>,
    startup: Arc<StartupStop>,
    sync_on_focus: bool,
    #[cfg(test)]
    pub(super) hold_sync: Option<futures::channel::oneshot::Receiver<()>>,
    #[cfg(all(test, unix))]
    threaded_batch: Option<std::sync::mpsc::Sender<demand::Completion>>,
}

impl ProjectLanguage {
    #[cfg(test)]
    pub(super) fn set_test_server(&mut self, root: PathBuf, executable: PathBuf) {
        self.configuration = Some(Arc::new(Configuration { root, executable }));
    }

    pub(super) fn configured(root: Option<&Path>) -> Self {
        let configuration = root.and_then(|root| {
            Some(Arc::new(Configuration {
                root: root.to_path_buf(),
                executable: typescript_executable()?,
            }))
        });
        Self {
            configuration,
            ..Self::default()
        }
    }

    pub(super) fn stop(&mut self, cx: &mut App) {
        self.stopped.store(true, Ordering::Release);
        self.startup.stop();
        if let Some(server) = self.server.take() {
            cx.background_spawn(async move {
                let _ = server.shutdown(IO_TIMEOUT);
            })
            .detach();
        }
    }

    pub(super) fn problems_stop_token(&self) -> Arc<AtomicBool> {
        self.stopped.clone()
    }

    pub(super) fn has_work(&self) -> bool {
        self.server.is_some() || self.running.is_some() || !self.versions.is_empty()
    }

    pub(super) fn server_pid(&self) -> Option<u32> {
        self.server.as_ref().map(ProjectSession::process_id)
    }

    pub(super) fn live(&self) -> bool {
        self.server.is_some()
    }

    pub(super) fn handles(&self, path: &Path) -> bool {
        self.configuration
            .as_ref()
            .is_some_and(|config| path.starts_with(&config.root))
            && storm_analysis::is_supported(path)
    }

    fn queue_close(&mut self, path: &Path) {
        if self.versions.remove(path).is_some() {
            self.pending.insert(path.to_path_buf(), None);
        }
    }

    fn sync_ready(&mut self, path: &Path, version: u64, force: bool) -> bool {
        let previous = self.versions.insert(path.to_path_buf(), version);
        force || previous != Some(version)
    }
}

impl MainWindow {
    pub(super) fn suspend_project_language(&mut self, cx: &mut Context<Self>) {
        self.language.sync_on_focus |= self.language.has_work();
        self.language.versions.clear();
        self.language.pending.clear();
        // Dropping a queued sender can wake the Problems worker immediately.
        self.language.stopped.store(true, Ordering::Release);
        self.language.startup.stop();
        self.language.requests.clear();
        if let Some(server) = self.language.server.take() {
            self.retire_language(server, cx);
        }
    }

    fn retire_language(&mut self, server: ProjectSession, cx: &mut Context<Self>) {
        let shutdown = async move { server.shutdown(IO_TIMEOUT) };
        #[cfg(all(test, unix))]
        let shutdown = demand::schedule(shutdown, self.language.threaded_batch.take());
        let shutdown = cx.background_spawn(shutdown);
        self.language.running = Some(cx.spawn(async move |entity, cx| {
            let _ = shutdown.await;
            let _ = entity.update(cx, |view, cx| {
                view.language.running = None;
                view.flush_language(cx);
            });
        }));
    }

    pub(super) fn resume_project_language(&mut self, cx: &mut Context<Self>) {
        if self.language.stopped.load(Ordering::Acquire) {
            self.language.stopped = Arc::default();
            self.language.startup = Arc::default();
        }
        let resume = std::mem::take(&mut self.language.sync_on_focus);
        if resume || self.language.has_work() {
            self.collect_language_documents(cx);
            self.flush_language(cx);
        }
    }

    pub(super) fn request_language<R: Request>(
        &mut self,
        path: PathBuf,
        byte: usize,
        params: impl FnOnce(TextDocumentPositionParams) -> R::Params + Send + 'static,
        cx: &mut Context<Self>,
    ) -> Option<futures::channel::oneshot::Receiver<Started<R::Result>>>
    where
        R::Result: Send + 'static,
    {
        self.request_language_document(
            path,
            move |session, path| session.request_at::<R>(path, byte, params),
            cx,
        )
    }

    pub(super) fn request_language_document<T: Send + 'static>(
        &mut self,
        path: PathBuf,
        request: impl FnOnce(&mut ProjectSession, &Path) -> Result<DocumentRequest<T>, storm_lsp::Error>
        + Send
        + 'static,
        cx: &mut Context<Self>,
    ) -> Option<futures::channel::oneshot::Receiver<Started<T>>> {
        if !self.runtime.active {
            return None;
        }
        // An active request can start the first batch. Keep the forced sync
        // ahead of dispatch so a disconnected session can be replaced first.
        self.queue_language_document(&path, true, cx);
        self.flush_language(cx);
        if !self.language.versions.contains_key(&path) {
            return None;
        }
        let (sender, receiver) = futures::channel::oneshot::channel();
        if self.language.requests.len() == MAX_QUEUED_REQUESTS {
            self.language.requests.pop_front();
        }
        let source = self.editors.get(&path)?.read(cx).buffer().rope().clone();
        let sender = Arc::new(sender);
        let owner = Arc::downgrade(&sender);
        let cancelled = move || owner.upgrade().is_none_or(|tx| tx.is_canceled());
        self.language.requests.push_back(LanguageJob {
            path: path.clone(),
            source,
            retry_after_start: true,
            cancelled: Box::new(cancelled.clone()),
            dispatch: Box::new(move |session| {
                if sender.is_canceled() {
                    return Ok(());
                }
                session.cancel_wait_if(cancelled);
                let encoding = session.position_encoding().clone();
                let reply = request(session, &path).map(|request| (request, encoding));
                let expired = matches!(reply, Err(storm_lsp::Error::Timeout));
                let sender = Arc::into_inner(sender).expect("only the worker owns the sender");
                let _ = sender.send(reply);
                if expired {
                    return Err(storm_lsp::Error::Timeout);
                }
                Ok(())
            }),
        });
        self.run_language(cx);
        Some(receiver)
    }

    pub(super) fn sync_language(&mut self, path: &Path, force: bool, cx: &mut Context<Self>) {
        // Open, edit and reload only maintain an existing session. First
        // demand collects current owners, so cold tabs need no snapshots.
        if !self.language.has_work() || self.language.stopped.load(Ordering::Acquire) {
            return;
        }
        self.queue_language_document(path, force, cx);
        self.flush_language(cx);
    }

    // Collect owner buffers as one batch. A split has no separate open state.
    fn collect_language_documents(&mut self, cx: &App) {
        let paths: Vec<_> = self.editors.keys().cloned().collect();
        for path in paths {
            self.queue_language_document(&path, false, cx);
        }
    }

    fn queue_language_document(&mut self, path: &Path, force: bool, cx: &App) {
        if !self.language.handles(path) {
            return;
        }
        let Some(editor) = self.editors.get(path) else {
            return;
        };
        let buffer = editor.read(cx).buffer();
        if buffer.rope().len_bytes() > MAX_SOURCE_BYTES {
            self.language.queue_close(path);
        } else if self.language.sync_ready(path, buffer.version(), force) {
            let snapshot = buffer.text_snapshot();
            drop(buffer);
            self.language
                .pending
                .insert(path.to_path_buf(), Some(snapshot));
        }
    }

    pub(super) fn close_language_document(&mut self, path: &Path, cx: &mut Context<Self>) {
        self.language.queue_close(path);
        self.flush_language(cx);
    }

    fn language_job_current(&self, job: &LanguageJob, cx: &App) -> bool {
        if (job.cancelled)() {
            return false;
        }
        self.editors
            .get(&job.path)
            .is_some_and(|editor| editor.read(cx).buffer().rope().is_instance(&job.source))
    }

    fn run_language(&mut self, cx: &mut Context<Self>) {
        if !self.runtime.active || self.language.running.is_some() {
            return;
        }
        let Some(configuration) = self.language.configuration.clone() else {
            return;
        };
        let current = self.language.server.take();
        if current.is_none() && self.language.pending.values().any(Option::is_some) {
            // A failed startup cleared versions. Use fresh demand to rebuild
            // the entire project, without scheduling retries on failure.
            self.collect_language_documents(cx);
        }
        let changes = std::mem::take(&mut self.language.pending);
        let mut requests = std::mem::take(&mut self.language.requests);
        requests.retain(|job| self.language_job_current(job, cx));
        let reused = current.is_some();
        let resume_sync = reused && changes.values().any(Option::is_some);
        let stopped = Arc::clone(&self.language.stopped);
        let invalidated = Arc::clone(&stopped);
        let startup = Arc::clone(&self.language.startup);
        let work = async move {
            #[cfg(all(test, unix))]
            let probe = held_pipes::Probe::new(&configuration);
            let disconnected = ProjectSession::disconnected;
            #[cfg(all(test, unix))]
            let disconnected = |session: &mut ProjectSession| {
                if probe.transport_only {
                    session.is_closed()
                } else {
                    disconnected(session)
                }
            };
            let mut session = match current {
                Some(mut session) => {
                    if disconnected(&mut session) {
                        return Err(BatchError::Disconnected(requests));
                    }
                    session
                }
                None if changes.values().any(Option::is_some)
                    && !stopped.load(Ordering::Acquire) =>
                {
                    ProjectSession::start_until(
                        &configuration.executable,
                        &configuration.root,
                        IO_TIMEOUT,
                        &startup,
                    )?
                }
                None => return Ok(None),
            };
            session.begin_batch(Arc::clone(&stopped), IO_TIMEOUT, move |_request| {
                #[cfg(all(test, unix))]
                {
                    let operation = if _request { "request" } else { "sync" };
                    restart::saturated(&configuration.root, operation);
                }
            });
            for (path, snapshot) in changes {
                if stopped.load(Ordering::Acquire) {
                    let _ = session.shutdown(IO_TIMEOUT);
                    return Ok(None);
                }
                #[cfg(all(test, unix))]
                probe.before_sync(&session, &path);
                let result = match snapshot {
                    Some(snapshot) => session.sync(&path, snapshot.text()),
                    None => session.close(&path),
                };
                if matches!(result, Err(storm_lsp::Error::Closed)) {
                    return Err(BatchError::disconnected(reused, requests));
                }
                result?;
                session.drain_notifications().for_each(drop);
            }
            if stopped.load(Ordering::Acquire) {
                let _ = session.shutdown(IO_TIMEOUT);
                return Ok(None);
            }
            while !requests.is_empty() {
                if stopped.load(Ordering::Acquire) {
                    let _ = session.shutdown(IO_TIMEOUT);
                    return Ok(None);
                }
                #[cfg(all(test, unix))]
                probe.before_dispatch(session.process_id(), requests.len());
                // A previous dispatch can outlive the child. Carry only the
                // unsent tail back through the editor snapshot checks.
                if disconnected(&mut session) {
                    return Err(BatchError::disconnected(reused, requests));
                }
                let request = requests.pop_front().expect("nonempty request queue");
                (request.dispatch)(&mut session)?;
            }
            Ok(Some(session))
        };
        #[cfg(all(test, unix))]
        let work = demand::schedule(work, self.language.threaded_batch.take());
        let work = cx.background_spawn(work);
        #[cfg(test)]
        let hold_sync = self.language.hold_sync.take();
        self.language.running = Some(cx.spawn(async move |entity, cx| {
            let result = work.await;
            #[cfg(test)]
            if let Some(release) = hold_sync {
                release.await.unwrap();
            }
            entity
                .update(cx, |view, cx| {
                    view.language.running = None;
                    if invalidated.load(Ordering::Acquire) {
                        if let Ok(Some(server)) = result {
                            view.retire_language(server, cx);
                        } else {
                            view.flush_language(cx);
                        }
                        return;
                    }
                    match result {
                        Ok(session) => view.language.server = session,
                        Err(BatchError::Disconnected(mut unsent)) => {
                            // Drop on the worker has reaped the previous child.
                            // Include edits and closes that arrived meanwhile.
                            unsent.append(&mut view.language.requests);
                            let excess = unsent.len().saturating_sub(MAX_QUEUED_REQUESTS);
                            unsent.drain(..excess);
                            unsent.retain(|job| view.language_job_current(job, cx));
                            view.language.requests = unsent;
                            view.language.versions.clear();
                            view.language.pending.clear();
                            if resume_sync || !view.language.requests.is_empty() {
                                view.collect_language_documents(cx);
                            }
                        }
                        Err(BatchError::Failed(error)) => {
                            eprintln!("openstorm: TypeScript service: {error}");
                            view.language.versions.clear();
                        }
                    }
                    view.flush_language(cx);
                })
                .ok();
        }));
    }

    fn flush_language(&mut self, cx: &mut Context<Self>) {
        if !self.language.pending.is_empty() || !self.language.requests.is_empty() {
            self.run_language(cx);
        }
    }
}

#[cfg(all(test, unix))]
mod demand;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{editor_panes::SplitVertically, init, open, tests::temp_project};
    use gpui_kit::{TestAppContext, VisualTestContext};

    #[test]
    fn bundled_typescript_resolves_only_inside_the_app() {
        let project = temp_project("bundled-typescript");
        let contents = project.join("OpenStorm.app/Contents");
        let executable = contents.join("MacOS/openstorm");
        let typescript = contents.join("Resources/typescript/lib/tsc");
        assert_eq!(bundled_typescript(&executable), None);
        std::fs::create_dir_all(typescript.parent().unwrap()).unwrap();
        std::fs::write(&typescript, "fixture").unwrap();
        assert_eq!(bundled_typescript(&executable), Some(typescript));
        assert_eq!(bundled_typescript(&contents.join("bin/openstorm")), None);
        std::fs::remove_dir_all(project).unwrap();
    }

    #[gpui_kit::test]
    async fn background_language_grace_restarts_on_each_focus_change(cx: &mut TestAppContext) {
        let project = temp_project("language-grace");
        let file = project.join("a.ts");
        cx.update(init);
        let task = cx.update(|cx| open(Some(project.clone()), cx));
        cx.run_until_parked();
        let window = task.await.unwrap();
        let activate = |cx: &mut TestAppContext, active| {
            window
                .update(cx, |view, _, cx| {
                    view.project_activation_changed(active, cx)
                })
                .unwrap();
            cx.run_until_parked();
        };
        let stopped = window
            .update(cx, |view, _, _| {
                view.language.versions.insert(file, 1);
                Arc::clone(&view.language.stopped)
            })
            .unwrap();

        activate(cx, false);
        cx.background_executor
            .advance_clock(Duration::from_secs(299));
        assert!(!stopped.load(Ordering::Acquire));
        activate(cx, true);
        activate(cx, false);
        cx.background_executor
            .advance_clock(Duration::from_secs(299));
        assert!(!stopped.load(Ordering::Acquire));
        cx.background_executor.advance_clock(Duration::from_secs(1));
        cx.run_until_parked();
        assert!(stopped.load(Ordering::Acquire));
        window
            .update(cx, |view, _, _| {
                assert!(view.language.versions.is_empty());
                assert!(view.language.sync_on_focus);
            })
            .unwrap();

        activate(cx, true);
        window
            .update(cx, |view, window, _| {
                assert!(!view.language.stopped.load(Ordering::Acquire));
                assert!(!view.language.sync_on_focus);
                window.remove_window();
            })
            .unwrap();
        cx.run_until_parked();
        std::fs::remove_dir_all(project).unwrap();
    }

    #[gpui_kit::test]
    async fn one_language_document_is_shared_until_the_last_split_closes(cx: &mut TestAppContext) {
        let project = temp_project("split-language");
        let root = project.canonicalize().unwrap();
        let file = root.join("a.ts");
        let notes = root.join("notes.txt");
        std::fs::write(&file, "const value = '🚀';").unwrap();
        std::fs::write(&notes, "Keep the project window open.").unwrap();
        cx.update(init);
        let task = cx.update(|cx| open(Some(root.clone()), cx));
        cx.run_until_parked();
        let window = task.await.expect("project window opens");
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        window
            .update(&mut cx, |view, _, cx| {
                view.language.configuration = Some(Arc::new(Configuration {
                    root,
                    executable: PathBuf::from("unused-test-server"),
                }));
                // Hold the queue where the worker would consume it. The LSP
                // integration fixtures cover the actual transport and child.
                view.language.running = Some(Task::ready(()));
                view.open_file(file.clone(), cx);
            })
            .unwrap();
        cx.run_until_parked();
        let initial_version = window
            .update(&mut cx, |view, _, _| {
                assert_eq!(view.language.pending.len(), 1);
                assert!(view.language.pending.remove(&file).unwrap().is_some());
                view.language.versions[&file]
            })
            .unwrap();
        std::fs::write(&file, "const updated = '🚀';").unwrap();
        window
            .update(&mut cx, |view, _, cx| {
                view.editors[&file].update(cx, |editor, cx| {
                    editor.select_to(3, false, cx);
                    editor.scroll_by(80., cx);
                });
            })
            .unwrap();
        cx.run_until_parked();
        window
            .update(&mut cx, |view, _, cx| {
                assert!(view.language.pending.is_empty());
                let replacement = storm_buffer::Buffer::load(&file).unwrap();
                assert_eq!(replacement.version(), initial_version);
                view.editors[&file].update(cx, |editor, cx| {
                    assert!(editor.reload_from_disk(replacement, cx));
                });
            })
            .unwrap();
        cx.run_until_parked();
        window
            .update(&mut cx, |view, _, _| {
                let update = view.language.pending.remove(&file).unwrap().unwrap();
                assert_eq!(update.text(), "const updated = '🚀';");
            })
            .unwrap();
        cx.dispatch_action(SplitVertically);
        cx.run_until_parked();
        window
            .update(&mut cx, |view, _, _| {
                assert!(view.language.pending.is_empty());
                assert_eq!(view.language.versions[&file], initial_version);
            })
            .unwrap();

        cx.simulate_keystrokes("a");
        cx.run_until_parked();
        window
            .update(&mut cx, |view, _, _| {
                assert_ne!(view.language.versions[&file], initial_version);
                assert_eq!(view.language.pending.len(), 1);
                assert!(view.language.pending.remove(&file).unwrap().is_some());
            })
            .unwrap();
        cx.simulate_keystrokes("cmd-z");
        cx.run_until_parked();
        window
            .update(&mut cx, |view, _, _| {
                view.language.pending.clear();
            })
            .unwrap();

        cx.simulate_keystrokes("cmd-w");
        cx.run_until_parked();
        window
            .update(&mut cx, |view, _, _| {
                assert!(view.language.pending.is_empty());
                assert!(view.language.versions.contains_key(&file));
            })
            .unwrap();
        window
            .update(&mut cx, |view, _, cx| view.open_file(notes, cx))
            .unwrap();
        cx.run_until_parked();
        window
            .update(&mut cx, |view, window, cx| {
                view.activate_tab(view.panes.active(), file.clone(), window, cx);
            })
            .unwrap();
        cx.simulate_keystrokes("cmd-w");
        cx.run_until_parked();
        window
            .update(&mut cx, |view, _, _| {
                assert_eq!(view.language.pending.len(), 1);
                assert!(view.language.pending.get(&file).unwrap().is_none());
                assert!(view.language.versions.is_empty());
            })
            .unwrap();
        std::fs::remove_dir_all(project).unwrap();
    }
}

#[cfg(all(test, unix))]
mod restart;

#[cfg(all(test, unix))]
mod held_pipes;

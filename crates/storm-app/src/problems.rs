use std::{
    collections::{BTreeMap, VecDeque},
    ops::Range,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use gpui_kit::{
    AppContext as _, Context, Entity, InteractiveElement as _, IntoElement, KeyBinding,
    MouseButton, ParentElement as _, Render, Styled as _, Subscription, Task,
    UniformListScrollHandle, Window, actions, div, px, rgb, uniform_list,
};
use storm_analysis::lint;
use storm_buffer::{Buffer, Rope};
use storm_lsp::lsp_types::{
    Diagnostic, DiagnosticSeverity, DocumentDiagnosticReport, DocumentDiagnosticReportResult,
    NumberOrString, PositionEncodingKind,
};
use storm_ui::Slot;

use crate::{EditorLocation, MainWindow, navigation::protocol_offset};

pub(crate) mod packaged;
mod status;

actions!(openstorm, [ToggleProblems]);

const DEBOUNCE: Duration = Duration::from_millis(300);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(3);
const MAX_SOURCE_BYTES: usize = 512 * 1024;
const MAX_PENDING: usize = 48;
const MAX_RESULTS: usize = 5000;

pub(super) fn key_bindings() -> Vec<KeyBinding> {
    vec![KeyBinding::new(
        "cmd-6",
        ToggleProblems,
        Some(MainWindow::KEY_CONTEXT),
    )]
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Source {
    TypeScript,
    Oxlint,
}

impl Source {
    fn label(self) -> &'static str {
        match self {
            Self::TypeScript => "TypeScript",
            Self::Oxlint => "Oxlint",
        }
    }
}

struct Problem {
    source: Source,
    error: bool,
    range: Range<usize>,
    message: String,
    code: String,
    fixes: Vec<lint::Fix>,
    diagnostic: Option<Diagnostic>,
}

struct FileProblems {
    source: Rope,
    version: u64,
    problems: Vec<Problem>,
    lint_error: Option<String>,
}

// Keep the slot occupied until the worker has reaped its helper. Dropping
// a GPUI task alone cannot interrupt a synchronous child exchange.
struct Job {
    path: PathBuf,
    source: Rope,
    version: u64,
    cancelled: Arc<AtomicBool>,
    _task: Task<()>,
}

impl Drop for Job {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Release);
    }
}

#[derive(Default)]
pub(super) struct ProjectProblems {
    pending: VecDeque<PathBuf>,
    delay: Option<Task<()>>,
    running: Option<Job>,
    #[cfg(test)]
    hold: Option<tests::Hold>,
    #[cfg(test)]
    threaded: bool,
    #[cfg(test)]
    before_reply: Option<futures::channel::oneshot::Receiver<()>>,
    #[cfg(test)]
    queued_waker: Option<std::task::Waker>,
    files: BTreeMap<PathBuf, FileProblems>,
    panel: Option<(Entity<ProblemsPanel>, Subscription)>,
}

#[derive(Clone)]
struct ProblemTarget {
    path: PathBuf,
    version: u64,
    source: Rope,
    offset: usize,
}

struct ProblemRow {
    target: ProblemTarget,
    path: String,
    detail: String,
    message: String,
    error: bool,
}

struct ProblemsPanel {
    rows: Vec<ProblemRow>,
    status: String,
    status_probe: Option<status::Probe>,
    scroll: UniformListScrollHandle,
}

impl gpui_kit::EventEmitter<ProblemTarget> for ProblemsPanel {}

impl Render for ProblemsPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let rows = uniform_list(
            "problems",
            self.rows.len(),
            cx.processor(|this, range: Range<usize>, _, cx| {
                range
                    .filter_map(|index| {
                        let row = this.rows.get(index)?;
                        let target = row.target.clone();
                        let color = if row.error {
                            rgb(0xe14f55)
                        } else {
                            rgb(0xce941f)
                        };
                        Some(
                            div()
                                .id(("problem", index))
                                .h(px(26.))
                                .px_2()
                                .flex()
                                .items_center()
                                .gap_2()
                                .cursor_pointer()
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(move |_, _, _, cx| cx.emit(target.clone())),
                                )
                                .child(div().text_color(color).child(if row.error {
                                    "Error"
                                } else {
                                    "Warning"
                                }))
                                .child(div().flex_none().child(row.path.clone()))
                                .child(div().text_xs().flex_none().child(row.detail.clone()))
                                .child(
                                    div().min_w_0().overflow_hidden().child(row.message.clone()),
                                ),
                        )
                    })
                    .collect()
            }),
        )
        .track_scroll(&self.scroll)
        .min_h_0()
        .flex_1();
        div()
            .size_full()
            .min_h_0()
            .flex()
            .flex_col()
            .text_sm()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .px_2()
                    .h(px(28.))
                    .child("Problems")
                    .child(div().text_xs().child(status::StatusText {
                        text: self.status.clone().into(),
                        probe: self.status_probe.clone(),
                    })),
            )
            .child(rows)
    }
}

impl MainWindow {
    pub(super) fn problem_fixes(
        &self,
        path: &Path,
        selection: Range<usize>,
        cx: &Context<Self>,
    ) -> (Vec<Diagnostic>, Vec<(String, lint::Fix)>) {
        let Some(file) = self.problems.files.get(path) else {
            return (Vec::new(), Vec::new());
        };
        let Some(editor) = self.editors.get(path) else {
            return (Vec::new(), Vec::new());
        };
        let buffer = editor.read(cx).buffer();
        if buffer.version() != file.version || !buffer.rope().is_instance(&file.source) {
            return (Vec::new(), Vec::new());
        }
        let problems = file.problems.iter().filter(|problem| {
            problem.range.start <= selection.end && selection.start <= problem.range.end
        });
        let diagnostics = problems
            .clone()
            .filter_map(|problem| problem.diagnostic.clone())
            .take(16)
            .collect();
        let fixes = problems
            .flat_map(|problem| {
                problem
                    .fixes
                    .iter()
                    .cloned()
                    .map(|fix| (problem.code.clone(), fix))
            })
            .take(24)
            .collect();
        (diagnostics, fixes)
    }

    pub(super) fn problems_enabled(&self, path: &Path) -> bool {
        self.tree()
            .is_some_and(|tree| path.starts_with(tree.root()))
            && storm_analysis::is_supported(path)
    }

    pub(super) fn queue_problems(&mut self, path: &Path, cx: &mut Context<Self>) {
        if !self.problems_enabled(path) {
            return;
        }
        let Some(editor) = self.editors.get(path) else {
            return;
        };
        let buffer = editor.read(cx).buffer();
        let current = self.problems.files.get(path).is_some_and(|file| {
            file.version == buffer.version() && buffer.rope().is_instance(&file.source)
        });
        if current {
            return;
        }
        if let Some(job) = &self.problems.running
            && job.path == path
        {
            if job.version == buffer.version()
                && job.source.is_instance(buffer.rope())
                && !job.cancelled.load(Ordering::Acquire)
            {
                return;
            }
            job.cancelled.store(true, Ordering::Release);
        }
        let supported_size = buffer.rope().len_bytes() <= MAX_SOURCE_BYTES;
        drop(buffer);
        let removed = self.problems.files.remove(path).is_some();
        self.problems.pending.retain(|pending| pending != path);
        if supported_size {
            self.enqueue_problems(path);
            self.delay_problems(cx);
        }
        if removed {
            self.refresh_problems(cx);
        }
    }

    fn enqueue_problems(&mut self, path: &Path) {
        if self.problems.pending.len() == MAX_PENDING {
            self.problems.pending.pop_front();
        }
        self.problems.pending.push_back(path.to_path_buf());
    }

    pub(super) fn close_problems(&mut self, path: &Path, cx: &mut Context<Self>) {
        if let Some(job) = &self.problems.running
            && job.path == path
        {
            job.cancelled.store(true, Ordering::Release);
        }
        self.problems.pending.retain(|pending| pending != path);
        if self.problems.files.remove(path).is_some() {
            self.refresh_problems(cx);
        }
    }

    fn delay_problems(&mut self, cx: &mut Context<Self>) {
        if !self.runtime.active
            || self.problems.pending.is_empty()
            || self.problems.running.is_some()
        {
            return;
        }
        let timer = cx.background_executor().timer(DEBOUNCE);
        self.problems.delay = Some(cx.spawn(async move |entity, cx| {
            timer.await;
            let _ = entity.update(cx, |view, cx| {
                view.problems.delay = None;
                view.collect_problems(cx);
            });
        }));
    }

    pub(super) fn pause_problems(&mut self) {
        self.problems.delay = None;
    }

    pub(super) fn resume_problems(&mut self, cx: &mut Context<Self>) {
        self.delay_problems(cx);
    }

    fn collect_problems(&mut self, cx: &mut Context<Self>) {
        let Some(path) = self.problems.pending.pop_front() else {
            return;
        };
        let Some(root) = self.tree().map(|tree| tree.root().to_path_buf()) else {
            return;
        };
        let Some(editor) = self.editors.get(&path) else {
            self.delay_problems(cx);
            return;
        };
        let buffer = editor.read(cx).buffer();
        let source = buffer.rope().clone();
        let version = buffer.version();
        drop(buffer);
        if source.len_bytes() > MAX_SOURCE_BYTES {
            self.delay_problems(cx);
            return;
        }
        let pending = self.request_language_document(
            path.clone(),
            |session, path| session.diagnostics(path, None),
            cx,
        );
        // Keep the original token. Focus can replace it before delivery.
        let session = pending
            .as_ref()
            .map(|_| self.language.problems_stop_token());
        #[cfg(test)]
        let mut pending = pending;
        #[cfg(test)]
        if let Some(waker) = self.problems.queued_waker.take() {
            let mut context = std::task::Context::from_waker(&waker);
            let receiver = std::pin::Pin::new(pending.as_mut().unwrap());
            assert!(receiver.poll(&mut context).is_pending());
        }
        #[cfg(test)]
        let before_reply = self.problems.before_reply.take();
        let work_source = source.clone();
        let work_path = path.clone();
        let cancelled = Arc::new(AtomicBool::new(false));
        let stop = cancelled.clone();
        let work = async move {
            if stop.load(Ordering::Acquire) {
                return None;
            }
            let text = work_source.to_string();
            let mut problems = Vec::new();
            let failure = match lint::lint_report(&root, &work_path, &text, &stop) {
                Ok(report) => {
                    for finding in report.findings {
                        let start = work_source.byte_to_char(finding.range.start);
                        let end = work_source.byte_to_char(finding.range.end);
                        problems.push(Problem {
                            source: Source::Oxlint,
                            error: finding.error,
                            range: start..end,
                            message: finding.message,
                            code: finding.code,
                            fixes: finding.fixes,
                            diagnostic: None,
                        });
                    }
                    report.helper_error
                }
                Err(error) => Some(error),
            };
            if stop.load(Ordering::Acquire) {
                return None;
            }
            let lint_error = failure.map(|error| {
                let visible = error.chars().filter(|c| !c.is_control());
                let reason: String = visible.take(160).collect();
                format!("Oxlint: {reason}. Check .oxlintrc.json and the tsgolint installation.")
            });
            #[cfg(test)]
            if let Some(release) = before_reply {
                release.await.unwrap();
            }
            let interrupted = if let Some(pending) = pending
                && let Ok(Ok((request, encoding))) = pending.await
                && let Ok(DocumentDiagnosticReportResult::Report(DocumentDiagnosticReport::Full(
                    report,
                ))) = request.wait(REQUEST_TIMEOUT)
            {
                problems.extend(type_problems(
                    &Buffer::new(&text),
                    report.full_document_diagnostic_report.items,
                    &encoding,
                ));
                false
            } else {
                session.is_some_and(|token| token.load(Ordering::Acquire))
            };
            problems.sort_by_key(|problem| (problem.range.start, !problem.error));
            let file = FileProblems {
                source: work_source,
                version,
                problems,
                lint_error,
            };
            Some((file, interrupted))
        };
        #[cfg(test)]
        let work = tests::schedule(work, self.problems.threaded);
        let work = cx.background_spawn(work);
        #[cfg(test)]
        let hold = self.problems.hold.take();
        let token = cancelled.clone();
        let key = path.clone();
        let task = cx.spawn(async move |entity, cx| {
            let file = work.await;
            #[cfg(test)]
            if let Some(hold) = hold {
                hold.wait(&file.as_ref().unwrap().0).await;
            }
            let _ = entity.update(cx, |view, cx| {
                let active = !token.load(Ordering::Acquire);
                view.problems.running = None;
                if active
                    && let Some((file, interrupted)) = file
                    && view.editors.get(&key).is_some_and(|editor| {
                        let buffer = editor.read(cx).buffer();
                        file.version == buffer.version() && buffer.rope().is_instance(&file.source)
                    })
                {
                    // Publish lint immediately. Only suspension can schedule
                    // another check, never an ordinary error or a missing peer.
                    if interrupted {
                        view.enqueue_problems(&key);
                    }
                    view.problems.files.insert(key.clone(), file);
                    view.update_problem_markers(&key, cx);
                    view.refresh_problems(cx);
                }
                view.delay_problems(cx);
            });
        });
        self.problems.running = Some(Job {
            path,
            source,
            version,
            cancelled,
            _task: task,
        });
    }

    pub(super) fn update_problem_markers(&self, path: &Path, cx: &mut Context<Self>) {
        let Some(file) = self.problems.files.get(path) else {
            return;
        };
        let mut lines = BTreeMap::new();
        for problem in &file.problems {
            let line = file.source.char_to_line(problem.range.start);
            *lines.entry(line).or_insert(false) |= problem.error;
        }
        let lines = Arc::new(lines);
        let owner = self.editors.get(path);
        for editor in owner.into_iter().chain(
            self.pane_editors
                .values()
                .filter_map(|editors| editors.get(path))
                .filter(|editor| Some(*editor) != owner),
        ) {
            editor.update(cx, |editor, cx| {
                editor.set_problem_lines(file.source.clone(), lines.clone(), cx);
            });
        }
    }

    pub(super) fn toggle_problems(
        &mut self,
        _: &ToggleProblems,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let dock = self.dock(window, cx);
        let visible = dock.read(cx).state().panel(Slot::Bottom) == Some("problems");
        if visible {
            dock.update(cx, |dock, cx| dock.close(Slot::Bottom, cx));
        } else {
            if self.problems.panel.is_none() {
                let panel = cx.new(|_| ProblemsPanel {
                    rows: Vec::new(),
                    status: String::new(),
                    status_probe: None,
                    scroll: UniformListScrollHandle::new(),
                });
                let events = cx.subscribe(&panel, |view, _, target: &ProblemTarget, cx| {
                    view.visit_problem(target, cx);
                });
                dock.update(cx, |dock, _| dock.add_panel("problems", panel.clone()));
                self.problems.panel = Some((panel, events));
            }
            self.refresh_problems(cx);
            dock.update(cx, |dock, cx| dock.open(Slot::Bottom, "problems", cx));
        }
        cx.notify();
    }

    fn visit_problem(&mut self, target: &ProblemTarget, cx: &mut Context<Self>) {
        let Some(editor) = self.editors.get(&target.path) else {
            return;
        };
        let buffer = editor.read(cx).buffer();
        if buffer.version() != target.version || !buffer.rope().is_instance(&target.source) {
            return;
        }
        let point = buffer.offset_to_point(target.offset);
        drop(buffer);
        self.open_file_at_location(target.path.clone(), Some(EditorLocation::Point(point)), cx);
    }

    fn refresh_problems(&self, cx: &mut Context<Self>) {
        let Some((panel, _)) = &self.problems.panel else {
            return;
        };
        let root = self.tree().map(|tree| tree.root());
        let mut rows = Vec::new();
        let status = self
            .problems
            .files
            .values()
            .find_map(|file| file.lint_error.as_deref());
        for (path, file) in &self.problems.files {
            if rows.len() == MAX_RESULTS {
                break;
            }
            let label = root
                .and_then(|root| path.strip_prefix(root).ok())
                .unwrap_or(path)
                .display();
            for problem in file.problems.iter().take(MAX_RESULTS - rows.len()) {
                let line = file.source.char_to_line(problem.range.start);
                rows.push(ProblemRow {
                    target: ProblemTarget {
                        path: path.clone(),
                        version: file.version,
                        source: file.source.clone(),
                        offset: problem.range.start,
                    },
                    path: format!("{label}:{}", line + 1),
                    detail: format!(
                        "{} {}{}",
                        problem.source.label(),
                        problem.code,
                        if problem.fixes.is_empty() {
                            ""
                        } else {
                            " · Fix available"
                        }
                    ),
                    message: problem.message.clone(),
                    error: problem.error,
                });
            }
        }
        let status = status.map_or_else(|| format!("{} in open files", rows.len()), str::to_owned);
        panel.update(cx, |panel, cx| {
            panel.rows = rows;
            panel.status = status;
            cx.notify();
        });
    }
}

fn type_problems(
    buffer: &Buffer,
    diagnostics: Vec<storm_lsp::lsp_types::Diagnostic>,
    encoding: &PositionEncodingKind,
) -> Vec<Problem> {
    diagnostics
        .into_iter()
        .filter_map(|diagnostic| {
            let start = protocol_offset(buffer, diagnostic.range.start, encoding)?;
            let end = protocol_offset(buffer, diagnostic.range.end, encoding)?;
            if start > end {
                return None;
            }
            let code = match &diagnostic.code {
                Some(NumberOrString::Number(code)) => code.to_string(),
                Some(NumberOrString::String(code)) => code.clone(),
                None => String::new(),
            };
            Some(Problem {
                source: Source::TypeScript,
                error: diagnostic.severity == Some(DiagnosticSeverity::ERROR),
                range: start..end,
                message: diagnostic.message.chars().take(500).collect(),
                code,
                fixes: Vec::new(),
                diagnostic: Some(diagnostic),
            })
        })
        .take(512)
        .collect()
}

#[cfg(test)]
mod tests {
    use std::{fs, time::Instant};

    use gpui_kit::{TestAppContext, VisualTestContext};

    use super::*;

    #[cfg(unix)]
    mod mounted;

    pub(super) struct Hold {
        ready: futures::channel::oneshot::Sender<(bool, usize, u64, Rope)>,
        release: futures::channel::oneshot::Receiver<()>,
    }

    impl Hold {
        pub(super) async fn wait(self, file: &FileProblems) {
            let fixes = file.problems.iter().map(|p| p.fixes.len()).sum();
            let failed = file.lint_error.is_some();
            let result = (failed, fixes, file.version, file.source.clone());
            let _ = self.ready.send(result);
            self.release.await.unwrap();
        }
    }

    // GPUI tests poll background tasks on the test thread. Let the lifecycle
    // test edit and close the window while the real helper is blocked.
    pub(super) async fn schedule<T: Send + 'static>(
        work: impl Future<Output = T> + Send + 'static,
        threaded: bool,
    ) -> T {
        if !threaded {
            return work.await;
        }
        let (send, receive) = futures::channel::oneshot::channel();
        std::thread::spawn(move || {
            let _ = send.send(futures::executor::block_on(work));
        });
        receive.await.unwrap()
    }

    #[gpui_kit::test]
    #[ignore = "requires OPENSTORM_TYPESCRIPT7 pointing to a native TypeScript 7 binary"]
    async fn native_typescript_problems_navigate_clear_on_edits_and_close(cx: &mut TestAppContext) {
        let root = crate::tests::temp_project("problems-panel");
        let path = root.join("source.ts");
        let source = "const icon = '🚀'; const value: number = 'bad';\nconsole.log(icon, value);\ndebugger;\n";
        fs::write(&path, source).unwrap();
        fs::write(root.join("tsconfig.json"), r#"{"files":["source.ts"]}"#).unwrap();
        fs::write(
            root.join(".oxlintrc.json"),
            r#"{"rules":{"no-debugger":"error"}}"#,
        )
        .unwrap();
        cx.executor().allow_parking();
        let executor = cx.executor().clone();
        cx.update(crate::init);
        let open = cx.update(|cx| crate::open(Some(root.clone()), cx));
        cx.run_until_parked();
        let window = open.await.unwrap();
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        window
            .update(&mut cx, |view, _, cx| view.open_file(path.clone(), cx))
            .unwrap();
        cx.run_until_parked();
        cx.dispatch_action(ToggleProblems);
        let deadline = Instant::now() + Duration::from_secs(8);
        loop {
            executor.advance_clock(DEBOUNCE);
            cx.run_until_parked();
            if window
                .update(&mut cx, |view, _, _| {
                    view.problems.files.contains_key(&path)
                })
                .unwrap()
            {
                break;
            }
            assert!(Instant::now() < deadline, "problems did not load");
            std::thread::sleep(Duration::from_millis(10));
        }
        window
            .update(&mut cx, |view, _, cx| {
                let file = &view.problems.files[&path];
                assert!(
                    file.problems
                        .iter()
                        .any(|problem| problem.source == Source::TypeScript
                            && problem.code == "2322")
                );
                assert!(
                    file.problems
                        .iter()
                        .any(|problem| problem.source == Source::Oxlint
                            && problem.code.contains("no-debugger"))
                );
                let panel = &view.problems.panel.as_ref().unwrap().0;
                let rows = &panel.read(cx).rows;
                let type_row = rows.iter().find(|row| row.detail.contains("2322")).unwrap();
                let lint_row = rows
                    .iter()
                    .find(|row| row.detail.contains("no-debugger"))
                    .unwrap();
                let stale = type_row.target.clone();
                let lint_target = lint_row.target.clone();
                assert_eq!(
                    lint_target.offset,
                    source[..source.find("debugger").unwrap()].chars().count()
                );
                assert_eq!(
                    stale.offset,
                    source[..source.find("value").unwrap()].chars().count()
                );
                view.visit_problem(&stale, cx);
                assert_eq!(view.editor().unwrap().read(cx).caret(), stale.offset);
                view.visit_problem(&lint_target, cx);
                assert_eq!(view.editor().unwrap().read(cx).caret(), lint_target.offset);
                view.editor().unwrap().update(cx, |editor, cx| {
                    let source = editor.buffer().rope().clone();
                    editor.apply_replacements(
                        &source,
                        vec![(
                            0..source.len_chars(),
                            "const value: number = 1;\nconsole.log(value);\n".into(),
                        )],
                        cx,
                    );
                });
            })
            .unwrap();
        cx.run_until_parked();
        window
            .update(&mut cx, |view, _, cx| {
                assert!(!view.problems.files.contains_key(&path));
                assert!(
                    view.problems
                        .panel
                        .as_ref()
                        .unwrap()
                        .0
                        .read(cx)
                        .rows
                        .is_empty()
                );
            })
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(8);
        loop {
            executor.advance_clock(DEBOUNCE);
            cx.run_until_parked();
            if window
                .update(&mut cx, |view, _, _| {
                    view.problems.files.contains_key(&path)
                })
                .unwrap()
            {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "problems did not refresh after the edit"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        window
            .update(&mut cx, |view, _, cx| {
                assert!(view.problems.files[&path].problems.is_empty());
                view.close_path(view.panes.active(), path.clone(), cx);
                assert!(!view.problems.files.contains_key(&path));
            })
            .unwrap();
        assert_eq!(fs::read_to_string(path).unwrap(), source);
        fs::remove_dir_all(root).unwrap();
    }
}

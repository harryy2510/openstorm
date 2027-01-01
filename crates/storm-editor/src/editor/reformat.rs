use std::ops::Range;
use std::path::PathBuf;
use std::rc::{Rc, Weak};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use gpui_kit::{Context, Task};
use storm_buffer::Rope;
use storm_format::Language;

use super::Editor;

pub(super) struct Formatting {
    version: u64,
    selected: Option<(usize, usize, u64)>,
    cancel: Arc<AtomicBool>,
    save_to: Option<PathBuf>,
    close: Option<Weak<u64>>,
    close_only: bool,
    _task: Task<()>,
}

impl Drop for Formatting {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

struct Edit {
    range: Range<usize>,
    text: String,
    chars: usize,
}

pub(super) struct Formatted {
    edits: Vec<Edit>,
    anchor: (usize, usize),
    head: (usize, usize),
}

impl Editor {
    pub fn format_on_save(&self) -> bool {
        self.format_on_save
    }

    pub fn set_format_on_save(&mut self, enabled: bool) {
        self.format_on_save = enabled;
    }

    pub(super) fn format_buffer(
        &mut self,
        save_to: Option<PathBuf>,
        cx: &mut Context<Self>,
    ) -> bool {
        if self
            .formatting
            .as_ref()
            .is_some_and(|job| job.save_to.is_some())
        {
            return true;
        }
        let Some(path) = self.path.clone() else {
            return false;
        };
        let Some(language) = Language::from_path(&path) else {
            return false;
        };
        let selection = self.selection();
        let selection = (save_to.is_none() && !selection.is_empty()).then_some(selection);
        let rope = self.buffer.borrow().rope().clone();
        let version = self.buffer.borrow().version();
        let (anchor, head) = (self.anchor, self.head);
        let selected = selection
            .as_ref()
            .filter(|_| language != Language::Json)
            .map(|_| (anchor, head, self.edit_generation()));
        let cancel = Arc::new(AtomicBool::new(false));
        let work_cancel = cancel.clone();
        let work = cx.background_executor().spawn(async move {
            format(
                &rope,
                selection,
                &path,
                language,
                (anchor, head),
                &work_cancel,
            )
        });
        let done = cancel.clone();
        self.format_error = None;
        self.formatting = Some(Formatting {
            version,
            selected,
            cancel,
            save_to,
            close: None,
            close_only: false,
            _task: cx.spawn(async move |entity, cx| {
                let result = work.await;
                entity
                    .update(cx, |editor, cx| editor.finish_format(done, result, cx))
                    .ok();
            }),
        });
        cx.notify();
        true
    }

    pub(super) fn bind_format_close(&mut self, accepted: &Rc<u64>, close_only: bool) {
        if let Some(job) = &mut self.formatting
            && job.save_to.is_some()
        {
            job.close = Some(Rc::downgrade(accepted));
            job.close_only |= close_only;
        }
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn hold_next_format(&mut self) {
        self.held_format = Some(None);
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn release_format(&mut self, cx: &mut Context<Self>) {
        let result = self.held_format.take().unwrap().expect("format returned");
        let cancel = self.formatting.as_ref().unwrap().cancel.clone();
        self.finish_format(cancel, result, cx);
    }

    // Returning to the original endpoints must not revive an obsolete request.
    pub(super) fn cancel_moved_format(&self) {
        if let Some(job) = &self.formatting
            && let Some((anchor, head, _)) = job.selected
            && (anchor, head) != (self.anchor, self.head)
        {
            job.cancel.store(true, Ordering::Relaxed);
        }
    }

    pub(super) fn cancel_edited_format(&mut self) {
        if let Some(job) = &self.formatting
            && job.version != self.buffer.borrow().version()
        {
            job.cancel.store(true, Ordering::Relaxed);
        }
    }

    fn finish_format(
        &mut self,
        cancel: Arc<AtomicBool>,
        result: Result<Formatted, String>,
        cx: &mut Context<Self>,
    ) {
        let Some(job) = self
            .formatting
            .take_if(|job| Arc::ptr_eq(&job.cancel, &cancel))
        else {
            return;
        };
        #[cfg(any(test, feature = "test-support"))]
        if let Some(slot) = &mut self.held_format {
            *slot = Some(result);
            self.formatting = Some(job);
            return;
        }
        let save_to = job.save_to.clone();
        let live = job
            .close
            .as_ref()
            .and_then(Weak::upgrade)
            .filter(|accepted| **accepted == self.edit_generation());
        // An accepted split edit has no new version until its layout is ready.
        let pending = !self.input_order.borrow().is_empty();
        let selection = (self.anchor, self.head, self.edit_generation());
        let current = !pending
            && job.selected.is_none_or(|request| request == selection)
            && (!job.close_only || live.is_some() || self.save_again)
            && job.version == self.buffer.borrow().version()
            && !cancel.load(Ordering::Relaxed);
        if current {
            match result {
                Ok(mut result) => {
                    // A JS selection produces at most one tightened replacement.
                    // Check its record, deletion and insertion before opening a group.
                    if job.selected.is_some()
                        && let Some(edit) = result.edits.first_mut()
                    {
                        let pair = (edit.range.clone(), std::mem::take(&mut edit.text));
                        let edits = std::slice::from_ref(&pair);
                        let fits = self.buffer.borrow().replacements_fit_history(edits);
                        edit.text = pair.1;
                        if !fits {
                            self.format_error = Some("Selection exceeds undo history".into());
                            cx.notify();
                            return;
                        }
                    }
                    let generation = self.edit_generation();
                    self.apply_format(result, cx);
                    if save_to.is_some() {
                        // Formatting is part of the accepted save, not new input.
                        self.edit_generation.set(generation);
                    }
                }
                Err(error) => self.format_error = Some(error),
            }
        }
        if let Some(path) = save_to {
            self.saving = false;
            if current {
                // A formatting error must not prevent an explicit save of the source.
                self.start_save(path, cx);
            } else {
                // Pending input restarts an ordinary format. A close response
                // can only follow the generation that the user accepted.
                if let Some(accepted) = live {
                    self.close_again = Rc::downgrade(&accepted);
                }
                let explicit = std::mem::take(&mut self.save_again);
                self.resume_save(explicit || (pending && job.close.is_none()), cx);
            }
        }
        cx.notify();
    }

    fn apply_format(&mut self, result: Formatted, cx: &mut Context<Self>) {
        if result.edits.is_empty() {
            return;
        }
        // Only the primary selection is remapped. Secondary carets added even
        // while formatting was in flight could now be beyond the end of the file.
        self.secondary.clear();
        let remap = |point, (from, to)| {
            if point == from {
                to
            } else {
                map_point(point, &result.edits, None)
            }
        };
        let anchor = remap(self.anchor, result.anchor);
        let head = remap(self.head, result.head);
        self.buffer.borrow_mut().start_group();
        for edit in result.edits.into_iter().rev() {
            self.edit_buffer(edit.range, &edit.text, cx);
        }
        self.buffer.borrow_mut().end_group();
        self.anchor = anchor.min(self.buffer.borrow().len_chars());
        self.head = head.min(self.buffer.borrow().len_chars());
        self.after_change(cx);
    }
}

fn map_point(point: usize, edits: &[Edit], source: Option<&Rope>) -> usize {
    let mut shift = 0;
    for edit in edits {
        if point < edit.range.start {
            break;
        }
        if point < edit.range.end {
            let within = source.map_or_else(
                || (point - edit.range.start).min(edit.chars),
                |source| {
                    let chars = source.slice(edit.range.start..point).chars();
                    let tokens = chars.filter(|ch| !ch.is_whitespace()).count();
                    edit.text
                        .chars()
                        .enumerate()
                        .filter(|(_, ch)| !ch.is_whitespace())
                        .nth(tokens)
                        .map_or(edit.chars, |(column, _)| column)
                },
            );
            return edit.range.start.saturating_add_signed(shift) + within;
        }
        shift += edit.chars as isize - edit.range.len() as isize;
    }
    point.saturating_add_signed(shift)
}

fn format(
    rope: &Rope,
    selection: Option<Range<usize>>,
    path: &std::path::Path,
    language: Language,
    (anchor, head): (usize, usize),
    cancel: &AtomicBool,
) -> Result<Formatted, String> {
    if cancel.load(Ordering::Relaxed) {
        return Err(storm_format::FormatError::Cancelled.to_string());
    }
    let range = selection.clone().unwrap_or(0..rope.len_chars());
    let contextual = selection.is_some() && language != Language::Json;
    let source = if contextual {
        rope.slice(..)
    } else {
        rope.slice(range.clone())
    };
    if source.len_bytes() > storm_format::MAX_FORMAT_BYTES {
        return Err(storm_format::FormatError::TooLarge {
            len: source.len_bytes(),
            max: storm_format::MAX_FORMAT_BYTES,
        }
        .to_string());
    }
    let options = path
        .parent()
        .and_then(storm_format::find_config)
        .as_deref()
        .map(storm_format::load_config)
        .transpose()
        .map_err(|error| error.to_string())?
        .unwrap_or_default();
    let source = source.to_string();
    if contextual {
        let bytes = rope.char_to_byte(range.start)..rope.char_to_byte(range.end);
        let edit = storm_format::format_selection(&source, bytes, language, &options, cancel)
            .map_err(|error| error.to_string())?;
        let edits = edit
            .into_iter()
            .map(|edit| Edit {
                range: rope.byte_to_char(edit.start)..rope.byte_to_char(edit.end),
                chars: edit.text.chars().count(),
                text: edit.text,
            })
            .collect::<Vec<_>>();
        return Ok(Formatted {
            anchor: (anchor, map_point(anchor, &edits, None)),
            head: (head, map_point(head, &edits, None)),
            edits,
        });
    }
    let formatted = storm_format::format_to_string(&source, language, &options, cancel)
        .map_err(|error| error.to_string())?;
    // Formatting a selected expression or statement must not insert a new line into the
    // surrounding code only because the formatter adds a document-ending newline.
    let formatted = if selection.is_some() && !source.ends_with('\n') {
        formatted
            .strip_suffix("\r\n")
            .or_else(|| formatted.strip_suffix('\n'))
            .unwrap_or(&formatted)
    } else {
        &formatted
    };
    let start = rope.char_to_byte(range.start);
    let edits = storm_format::minimal_edits(&source, formatted)
        .into_iter()
        .map(|edit| Edit {
            range: rope.byte_to_char(start + edit.start)..rope.byte_to_char(start + edit.end),
            chars: edit.text.chars().count(),
            text: edit.text,
        })
        .collect::<Vec<_>>();
    Ok(Formatted {
        anchor: (anchor, map_point(anchor, &edits, Some(rope))),
        head: (head, map_point(head, &edits, Some(rope))),
        edits,
    })
}

#[cfg(test)]
mod selection_tests;

#[cfg(test)]
mod tests {
    use std::fs;

    use gpui_kit::TestAppContext;

    use crate::editor::tests::open;
    use crate::editor::{Editor, Motion};

    #[gpui_kit::test]
    fn reformat_code_keeps_the_caret_on_its_token_and_undo_restores_the_document(
        cx: &mut TestAppContext,
    ) {
        cx.update(crate::init);
        let source = "const foo={one:1,two:2};\nconst bar={three:3};\n";
        let (editor, cx) = open(cx, source, Some("sample.ts".into()));
        editor.update(cx, |editor, cx| {
            editor.select_to(source.find("two").unwrap(), false, cx)
        });
        cx.simulate_keystrokes("alt-cmd-l");
        cx.run_until_parked();
        editor.read_with(cx, |editor, _| {
            let formatted = editor.buffer().rope().to_string();
            assert_eq!(
                formatted,
                "const foo = { one: 1, two: 2 };\nconst bar = { three: 3 };\n"
            );
            assert_eq!(editor.caret(), formatted.find("two").unwrap());
        });
        cx.simulate_keystrokes("cmd-z");
        assert_eq!(
            editor.read_with(cx, |editor, _| editor.buffer().rope().to_string()),
            source
        );
    }

    #[gpui_kit::test]
    fn an_edit_before_formatting_finishes_drops_the_outdated_edits(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let (editor, cx) = open(cx, "const x={a:1};\n", Some("sample.ts".into()));
        editor.update(cx, |editor, cx| {
            assert!(editor.format_buffer(None, cx));
            editor.replace(0..0, "// keep\n", cx);
        });
        cx.run_until_parked();
        assert_eq!(
            editor.read_with(cx, |editor, _| editor.buffer().rope().to_string()),
            "// keep\nconst x={a:1};\n"
        );
    }

    // Deliver the first whitespace insertion before the executor resumes layout.
    fn deliver_format(editor: &mut Editor, cx: &mut gpui_kit::Context<Editor>) {
        let cancel = editor.formatting.as_ref().unwrap().cancel.clone();
        let result = super::Formatted {
            edits: vec![super::Edit {
                range: 7..7,
                text: " ".into(),
                chars: 1,
            }],
            anchor: (0, 0),
            head: (0, 0),
        };
        editor.finish_format(cancel, Ok(result), cx);
    }

    #[gpui_kit::test]
    fn pending_split_input_invalidates_format_before_replay(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let dir = std::env::temp_dir().join(format!("storm-split-format-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join(".prettierrc.json"), "{}").unwrap();
        let path = dir.join("sample.ts");
        let source = "const x={a:1};\n";
        for delayed in [false, true] {
            fs::write(&path, source).unwrap();
            let (owner, cx) = open(cx, source, Some(path.clone()));
            let split = owner.update(cx, Editor::split);
            owner.update(cx, |editor, cx| assert!(editor.format_buffer(None, cx)));
            split.update(cx, |editor, cx| {
                if delayed {
                    editor.delay_next_row(10);
                } else {
                    editor.test_row_step = Some(10);
                }
                editor.move_caret(Motion::Down, true, cx);
                editor.type_text("b", cx);
            });
            owner.update(cx, |editor, cx| {
                deliver_format(editor, cx);
                editor.save(cx);
            });
            cx.run_until_parked();
            assert_eq!(fs::read_to_string(&path).unwrap(), "b:1};\n");
            split.read_with(cx, |editor, _| {
                assert_eq!(editor.caret(), 1);
                assert_eq!(editor.buffer().rope().to_string(), "b:1};\n");
                assert!(!editor.buffer().is_modified());
            });
            cx.simulate_keystrokes("cmd-z");
            owner.read_with(cx, |editor, _| {
                assert_eq!(editor.buffer().rope().to_string(), source);
                assert!(!editor.buffer().can_undo());
            });
        }
        fs::remove_dir_all(dir).unwrap();
    }

    #[gpui_kit::test]
    fn format_on_save_restarts_after_pending_split_input(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let dir = std::env::temp_dir().join(format!("storm-split-save-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join(".prettierrc.json"), "{}").unwrap();
        let path = dir.join("save.ts");
        let (owner, cx) = open(cx, "", Some(path.clone()));
        owner.update(cx, |editor, cx| {
            editor.replace(0..0, "const x={a:1};\n", cx);
            editor.select_to(0, false, cx);
            editor.set_format_on_save(true);
            editor.save(cx);
        });
        let split = owner.update(cx, Editor::split);
        split.update(cx, |editor, cx| {
            editor.delay_next_row(6);
            editor.move_caret(Motion::Down, false, cx);
            editor.type_text("y", cx);
        });
        owner.update(cx, |editor, cx| {
            deliver_format(editor, cx);
            assert!(editor.is_saving());
            assert!(editor.save_after_input);
        });
        cx.run_until_parked();
        assert_eq!(fs::read_to_string(&path).unwrap(), "const yx = { a: 1 };\n");
        owner.read_with(cx, |editor, _| {
            assert!(!editor.is_saving());
            assert!(!editor.buffer().is_modified());
        });
        fs::remove_dir_all(dir).unwrap();
    }

    #[gpui_kit::test]
    fn shrinking_format_on_save_clears_secondary_carets(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let dir = std::env::temp_dir().join(format!("storm-shrink-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join(".prettierrc.json"), "{}").unwrap();
        let path = dir.join("save.ts");
        let (editor, cx) = open(cx, "", Some(path.clone()));
        let source = "const                  x=1;";
        editor.update(cx, |editor, cx| {
            editor.set_format_on_save(true);
            editor.replace(0..0, source, cx);
            editor.toggle_caret(0, cx);
            assert_eq!(editor.secondary[0].head, source.len());
        });
        cx.simulate_keystrokes("cmd-s");
        cx.run_until_parked();
        let formatted = "const x = 1;\n";
        assert_eq!(fs::read_to_string(path).unwrap(), formatted);
        editor.read_with(cx, |editor, _| {
            assert!(editor.secondary.is_empty());
            assert_eq!(editor.caret(), 0);
        });
        cx.simulate_keystrokes("a");
        assert_eq!(
            editor.read_with(cx, |editor, _| editor.buffer().rope().to_string()),
            "aconst x = 1;\n"
        );
        cx.simulate_keystrokes("cmd-z");
        assert_eq!(
            editor.read_with(cx, |editor, _| editor.buffer().rope().to_string()),
            formatted
        );
        fs::remove_dir_all(dir).unwrap();
    }

    #[gpui_kit::test]
    fn formatting_clears_carets_added_while_it_runs(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let source = "const                  x=1;";
        let (editor, cx) = open(cx, source, Some("sample.ts".into()));
        editor.update(cx, |editor, cx| {
            editor.select_to(source.len(), false, cx);
            assert!(editor.format_buffer(None, cx));
            editor.toggle_caret(0, cx);
            assert_eq!(editor.secondary[0].head, source.len());
        });
        cx.run_until_parked();
        editor.read_with(cx, |editor, _| {
            assert_eq!(editor.buffer().rope().to_string(), "const x = 1;\n");
            assert!(editor.secondary.is_empty());
            assert_eq!(editor.caret(), 0);
        });
    }

    #[gpui_kit::test]
    fn enabled_format_on_save_writes_the_formatted_document(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let dir =
            std::env::temp_dir().join(format!("openstorm-format-on-save-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join(".prettierrc.json"), "{}").unwrap();
        let path = dir.join("save.ts");
        let (editor, cx) = open(cx, "const x={a:1};\n", Some(path.clone()));
        editor.update(cx, |editor, cx| {
            assert!(!editor.format_on_save());
            editor.set_format_on_save(true);
            editor.replace(6..7, "y", cx);
        });
        cx.simulate_keystrokes("cmd-s");
        cx.run_until_parked();
        assert_eq!(fs::read_to_string(path).unwrap(), "const y = { a: 1 };\n");
        assert!(!editor.read_with(cx, |editor, _| editor.buffer().is_modified()));
        fs::remove_dir_all(dir).unwrap();
    }
}

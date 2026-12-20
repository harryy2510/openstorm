//! Prepares project replacements off the UI thread, then stages them as editor changes.

use std::collections::HashMap;
use std::fs::File;
use std::io::Read as _;
use std::path::PathBuf;

use gpui_kit::{Context, Entity};
use storm_buffer::{Buffer, Rope};
use storm_search::{Cancel, FileEdits};

use crate::{MainWindow, project_find::ProjectFind};

const MAX_PREPARED_BYTES: u64 = 32 * 1024 * 1024;

struct Prepared {
    path: PathBuf,
    buffer: Option<Buffer>,
    source: Rope,
    edits: Vec<(std::ops::Range<usize>, String)>,
}

fn prepare(
    plans: Vec<FileEdits>,
    mut open_files: HashMap<PathBuf, (Rope, bool)>,
    cancel: &Cancel,
) -> Result<Vec<Prepared>, String> {
    let mut remaining = MAX_PREPARED_BYTES;
    let mut prepared = Vec::new();
    for plan in plans {
        if cancel.is_cancelled() {
            return Err("Replacement preparation cancelled".into());
        }
        let path = plan.path.clone();
        let file = File::open(&path)
            .map_err(|error| format!("Could not open {}: {error}", path.display()))?;
        let mut bytes = Vec::new();
        file.take(remaining + 1)
            .read_to_end(&mut bytes)
            .map_err(|error| format!("Could not read {}: {error}", path.display()))?;
        remaining = remaining.checked_sub(bytes.len() as u64).ok_or_else(|| {
            "The selected files exceed 32 MB. Narrow the file mask and preview again.".to_owned()
        })?;
        let disk = Buffer::from_bytes(&bytes)
            .map_err(|error| format!("Could not load {}: {error}", path.display()))?;
        let open = open_files.remove(&path);
        if let Some((source, bom)) = &open
            && (source != disk.rope() || *bom != disk.has_bom())
        {
            return Err(format!(
                "Save or reload {}, then preview again.",
                path.display()
            ));
        }
        let edits = plan
            .into_text_replacements(&disk.rope().to_string())
            .ok_or_else(|| {
                format!(
                    "{} changed. Preview the replacements again.",
                    path.display()
                )
            })?;
        if edits.is_empty() {
            continue;
        }
        let edits: Vec<_> = edits
            .into_iter()
            .map(|edit| (edit.range, edit.replacement))
            .collect();
        if !disk.replacements_fit_history(&edits) {
            return Err(format!(
                "Undo limit exceeded for {}. Narrow the search and preview again.",
                path.display()
            ));
        }
        // Keep the open rope's identity for the final UI freshness check.
        let (source, buffer) = match open {
            Some((source, _)) => (source, None),
            None => (disk.rope().clone(), Some(disk)),
        };
        prepared.push(Prepared {
            path,
            buffer,
            source,
            edits,
        });
    }
    Ok(prepared)
}

impl MainWindow {
    pub(super) fn stage_project_replacements(
        &mut self,
        panel: Entity<ProjectFind>,
        preview: u64,
        plans: Vec<FileEdits>,
        cancel: Cancel,
        cx: &mut Context<Self>,
    ) {
        let pane = self.panes.active();
        let open_files = plans
            .iter()
            .filter_map(|plan| {
                let buffer = self.editors.get(&plan.path)?.read(cx).buffer();
                Some((plan.path.clone(), (buffer.rope().clone(), buffer.has_bom())))
            })
            .collect();
        let work = cx
            .background_executor()
            .spawn(async move { prepare(plans, open_files, &cancel) });
        cx.spawn(async move |entity, cx| {
            let result = work.await;
            entity
                .update(cx, |view, cx| {
                    if !view.project_find.as_ref().is_some_and(|(active, _)| {
                        *active == panel && panel.read(cx).preview_is_current(preview)
                    }) {
                        return;
                    }
                    let status = match result {
                        Ok(files) if view.panes.tabs(pane).is_some() => {
                            view.stage_replacements(pane, files, cx)
                        }
                        Ok(_) => {
                            Err("The editor pane closed. Preview the replacements again.".into())
                        }
                        Err(error) => Err(error),
                    };
                    panel.update(cx, |panel, cx| panel.finish_replace(status, cx));
                })
                .ok();
        })
        .detach();
    }

    fn stage_replacements(
        &mut self,
        pane: storm_workspace::PaneId,
        files: Vec<Prepared>,
        cx: &mut Context<Self>,
    ) -> Result<usize, String> {
        // Preflight every document before changing the first one. This method
        // runs in one UI update, so other edits cannot interleave with it.
        for file in &files {
            let ready = match self.editors.get(&file.path) {
                Some(editor) if file.buffer.is_none() => {
                    let editor = editor.read(cx);
                    editor.can_apply_edits() && editor.buffer().rope().is_instance(&file.source)
                }
                None => file.buffer.is_some(),
                Some(_) => false,
            };
            if !ready {
                return Err(format!(
                    "{} changed. Preview the replacements again.",
                    file.path.display()
                ));
            }
        }
        let count = files.len();
        for file in files {
            if let Some(buffer) = file.buffer {
                self.add_tab(pane, file.path.clone(), buffer, cx);
            }
            self.editors[&file.path].update(cx, |editor, cx| {
                let changed = editor.apply_replacements(&file.source, file.edits, cx);
                debug_assert!(changed);
            });
        }
        // Leave the popup focused until the user dismisses it or visits a match.
        self.focus_editor = false;
        Ok(count)
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use storm_search::{FindOptions, replace_in_files, scan};

    use super::*;

    #[test]
    fn changed_file_rejects_the_whole_replacement() {
        let root = crate::tests::temp_project("stale-project-replace");
        let first = root.join("a.md");
        let second = root.join("b.md");
        fs::write(&first, "first need\n").unwrap();
        fs::write(&second, "second need\n").unwrap();
        let cancel = Cancel::new();
        let files = scan(&root, &cancel).unwrap().snapshot();
        let mut plans = Vec::new();
        replace_in_files(
            &root,
            &files,
            &FindOptions::new("need"),
            "want",
            &cancel,
            |file| {
                plans.push(file);
            },
        )
        .unwrap();
        assert_eq!(plans.len(), 2);

        let dirty = Rope::from_str("edited need\n");
        assert!(
            prepare(
                plans.clone(),
                HashMap::from([(second.clone(), (dirty, false))]),
                &cancel,
            )
            .is_err()
        );
        fs::write(&second, "updated need\n").unwrap();
        let Err(error) = prepare(plans, HashMap::new(), &cancel) else {
            panic!("a disk change must invalidate the replacement");
        };
        assert!(error.contains("b.md changed"));
        assert_eq!(fs::read_to_string(&first).unwrap(), "first need\n");
        fs::remove_dir_all(root).unwrap();
    }
}

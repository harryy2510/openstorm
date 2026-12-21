//! Coalesce watcher events through the document owner's serialized saves.

use std::{
    io::{self, Write},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
};

use storm_buffer::Snapshot;

use super::*;

#[derive(Default)]
pub(super) struct Source {
    writes: Arc<Writes>,
    // Move File supplies its own comparison until the next successful save.
    reset_at: u64,
    waiting: bool,
    conflict_at: Option<u64>,
}

#[derive(Default)]
struct Writes {
    serial: AtomicU64,
    // One shared root from load, accepted reload or successful write.
    latest: Mutex<Option<Snapshot>>,
}

impl Writes {
    fn serial(&self) -> u64 {
        self.serial.load(Ordering::Acquire)
    }

    fn record(&self, snapshot: &Snapshot) {
        *self.latest.lock().unwrap() = Some(snapshot.clone());
        self.serial.fetch_add(1, Ordering::Release);
    }

    fn matches(&self, disk: &Buffer) -> bool {
        let saved = self.latest.lock().unwrap().clone();
        saved.is_some_and(|saved| {
            let bom = if disk.has_bom() { "\u{feff}" } else { "" };
            let mut bytes = Compare(bom.bytes().chain(disk.rope().bytes()));
            saved.write_to(&mut bytes).is_ok() && bytes.0.next().is_none()
        })
    }
}

// Compare Snapshot::write_to in place, including the BOM, without flattening either rope.
struct Compare<I>(I);

impl<I: Iterator<Item = u8>> Write for Compare<I> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if self.0.by_ref().take(buf.len()).eq(buf.iter().copied()) {
            Ok(buf.len())
        } else {
            Err(io::ErrorKind::InvalidData.into())
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl MainWindow {
    pub(super) fn watch_reload(
        &mut self,
        path: PathBuf,
        editor: &Entity<Editor>,
        cx: &mut Context<Self>,
    ) -> Subscription {
        // Moving the document replaces its path subscription, not its save observer.
        let source = self
            .reload_sources
            .entry(editor.entity_id())
            .or_insert_with(|| {
                let source = Source::default();
                let writes = source.writes.clone();
                editor.update(cx, |editor, _| {
                    *writes.latest.lock().unwrap() = Some(editor.buffer().text_snapshot());
                    editor.observe_saved(move |snapshot, _| writes.record(snapshot));
                });
                source
            });
        source.reset_at = source.writes.serial();
        source.waiting = false;
        source.conflict_at = None;
        cx.observe(editor, move |this, owner, cx| {
            if this.editors.get(&path) != Some(&owner) {
                return;
            }
            let Some(source) = this.reload_sources.get_mut(&owner.entity_id()) else {
                return;
            };
            let saving = owner.read(cx).is_saving();
            // The earlier tab observer clears warnings on a clean transition.
            // Undo can make the buffer clean without reconciling disk.
            if let Some(serial) = source.conflict_at {
                if !saving && source.writes.serial() != serial {
                    source.conflict_at = None;
                    this.panes.set_conflict(&path, false);
                    cx.notify();
                } else if !this.panes.all_tabs().any(|tabs| tabs.has_conflict(&path)) {
                    this.panes.set_conflict(&path, true);
                    cx.notify();
                }
            }
            if !saving && std::mem::take(&mut source.waiting) {
                this.reloading.remove(&path);
                this.reload_path(&path, cx);
            }
        })
    }

    pub(super) fn reload_path(&mut self, path: &Path, cx: &mut Context<Self>) {
        if self.moving_file(path) {
            return;
        }
        let Some(editor) = self.editors.get(path).cloned() else {
            return;
        };
        if let Some(again) = self.reloading.get_mut(path) {
            *again = true;
            return;
        }
        self.reloading.insert(path.to_path_buf(), false);
        self.refresh_test_gutter(path, cx);
        let moved = self.moved_disk_text(path);
        let id = editor.entity_id();
        let source = self.reload_sources.get_mut(&id).unwrap();
        if editor.read(cx).is_saving() {
            source.waiting = true;
            return;
        }
        let writes = source.writes.clone();
        let serial = writes.serial();
        let current = editor.read(cx).buffer();
        let version = current.version();
        let root = current.rope().clone();
        let compare_baseline =
            current.is_modified() && (moved.is_none() || serial != source.reset_at);
        let (rope, bom) = moved.unwrap_or_else(|| (root.clone(), current.has_bom()));
        drop(current);
        let path = path.to_path_buf();
        let read_path = path.clone();
        #[cfg(test)]
        let hold = self.reload_probe.start();
        let read = cx.background_executor().spawn(async move {
            Buffer::load(&read_path).map(|buffer| {
                let same = if compare_baseline {
                    writes.matches(&buffer)
                } else {
                    buffer.has_bom() == bom && buffer.rope() == &rope
                };
                (!same).then_some(buffer)
            })
        });
        cx.spawn(async move |this, cx| {
            let result = read.await;
            #[cfg(test)]
            if let Some(hold) = hold {
                let _ = hold.await;
            }
            this.update(cx, |this, cx| {
                let Some(editor) = this.editors.get(&path).cloned() else {
                    return;
                };
                if editor.entity_id() != id {
                    return;
                }
                #[cfg(test)]
                if editor.read(cx).is_saving() && matches!(result, Ok(None)) {
                    this.reload_probe.unchanged_during_save += 1;
                }
                let again = this.reloading.remove(&path).unwrap_or(false);
                let source = &this.reload_sources[&id];
                let owner = editor.read(cx);
                if again
                    || owner.is_saving()
                    || source.writes.serial() != serial
                    || owner.buffer().version() != version
                    || !owner.buffer().rope().is_instance(&root)
                {
                    this.reload_path(&path, cx);
                    return;
                }
                let conflict = match result {
                    Ok(Some(buffer)) => {
                        let baseline = buffer.text_snapshot();
                        if editor.update(cx, |editor, cx| editor.reload_from_disk(buffer, cx)) {
                            let source = this.reload_sources.get_mut(&id).unwrap();
                            // The read finished and no save is active. Release the old
                            // tree on a worker even if it shares nothing with the new one.
                            let old = source.writes.latest.lock().unwrap().replace(baseline);
                            cx.background_executor()
                                .spawn(async move { drop(old) })
                                .detach();
                            source.reset_at = serial;
                            false
                        } else {
                            true
                        }
                    }
                    Ok(None) => false,
                    Err(_) => true,
                };
                let source = this.reload_sources.get_mut(&id).unwrap();
                source.conflict_at = conflict.then_some(serial);
                this.panes.set_conflict(&path, conflict);
                this.git_gutter(&path, cx);
                if !conflict {
                    this.refresh_test_gutter(&path, cx);
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }
}

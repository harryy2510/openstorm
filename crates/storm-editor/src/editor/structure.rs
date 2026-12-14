use gpui_kit::{Context, Task};
use storm_buffer::Rope;

use super::Editor;

pub(super) struct Location {
    pub(super) source: Rope,
    pub(super) caret: usize,
}

impl Location {
    pub(super) fn is_current(&self, source: &Rope, caret: usize) -> bool {
        self.caret == caret && self.source.is_instance(source)
    }
}

#[derive(Default)]
pub(super) struct Brackets {
    query: Option<Task<()>>,
    result: Option<(Location, Option<[usize; 2]>)>,
    jump: Option<Location>,
}

impl Editor {
    pub(super) fn bracket_offsets(&self) -> Option<[usize; 2]> {
        let (location, offsets) = self.brackets.result.as_ref()?;
        if !location.is_current(self.buffer.borrow().rope(), self.head) {
            return None;
        }
        *offsets
    }

    pub(super) fn sync_brackets(&mut self, jump: bool, cx: &mut Context<Self>) {
        let Some(highlighter) = &self.highlighter else {
            return;
        };
        let buffer = self.buffer.borrow();
        let source = buffer.rope();
        let caret = self.head;
        if let Some((_, offsets)) = self
            .brackets
            .result
            .as_ref()
            .filter(|(location, _)| location.is_current(source, caret))
        {
            let target = jump.then_some(*offsets).flatten();
            drop(buffer);
            if let Some([_, matching]) = target {
                self.select_to(matching, false, cx);
            }
            return;
        }
        let delimiter = |offset| {
            source
                .get_char(offset)
                .is_some_and(|ch| matches!(ch, '(' | ')' | '[' | ']' | '{' | '}'))
        };
        if !delimiter(caret) && !(caret > 0 && delimiter(caret - 1)) {
            self.brackets.result = Some((
                Location {
                    source: source.clone(),
                    caret,
                },
                None,
            ));
            self.brackets.jump = None;
            return;
        }
        if jump {
            self.brackets.jump = Some(Location {
                source: source.clone(),
                caret,
            });
        }
        if self.brackets.query.is_some() {
            return;
        }
        let Some(tree) = highlighter.structure() else {
            return;
        };
        let location = Location {
            source: source.clone(),
            caret,
        };
        let work = cx.background_executor().spawn(async move {
            let source = &location.source;
            let offsets = tree
                .matching_delimiter(source.char_to_byte(location.caret))
                .map(|pair| {
                    [
                        source.byte_to_char(pair.at),
                        source.byte_to_char(pair.matching),
                    ]
                });
            (location, offsets)
        });
        self.brackets.query = Some(cx.spawn(async move |entity, cx| {
            let (location, offsets) = work.await;
            let _ = entity.update(cx, |editor, cx| {
                editor.brackets.query = None;
                let buffer = editor.buffer.borrow();
                let source = buffer.rope();
                let caret = editor.head;
                if location.is_current(source, caret) {
                    editor.brackets.result = Some((location, offsets));
                    let jump = editor
                        .brackets
                        .jump
                        .take()
                        .is_some_and(|jump| jump.is_current(source, caret));
                    drop(buffer);
                    if let Some([_, matching]) = offsets.filter(|_| jump) {
                        editor.select_to(matching, false, cx);
                    }
                }
                cx.notify();
            });
        }));
    }
}

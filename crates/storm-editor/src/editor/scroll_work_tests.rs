use std::cell::Cell;
use std::io::Write as _;

use gpui_kit::{TestAppContext, VisualTestContext};
use storm_ui::{Theme as UiTheme, ThemeOverride};

use super::*;
use scroll_frame::{Observer, Sample, digest};

#[gpui_kit::test]
fn scroll_work_counts(cx: &mut TestAppContext) {
    cx.update(crate::init);
    let text = "const value = 42;\n".repeat(300);
    let other = cx.new(|cx| Editor::new(Buffer::new(&text), Some("other.ts".into()), cx));
    let (editor, cx) = super::tests::open(cx, &text, Some("main.ts".into()));
    cx.run_until_parked();
    let probe = Probe::new(std::time::Instant::now);
    let frames = Rc::new(RefCell::new(Vec::new()));
    editor.update(cx, |editor, _| {
        editor.highlighter = Some(Highlighter::new(Language::TypeScript));
        editor.viewport.take();
        editor.held = Some(None);
        editor.work = Some(probe.clone());
        let observer = probe.clone();
        let seen = frames.clone();
        editor.set_paint_probe(Some(Rc::new(move |_| {
            seen.borrow_mut().push(observer.take());
        })));
    });

    for step in 1..=3 {
        let before = editor.read_with(cx, |e, _| e.layout().visible_lines());
        assert!(before.len() > 10);
        frames.borrow_mut().clear();
        probe.begin(before.clone());
        other.update(cx, |e, cx| {
            e.highlighter = Some(Highlighter::new(Language::TypeScript));
            e.sync_highlights(cx);
        });
        editor.update(cx, |e, cx| {
            e.scroll_by(f64::from(e.layout().metrics.line_height) * 10., cx);
            if step == 3 {
                let stale = e.held.take().unwrap().unwrap();
                e.edit_buffer(0..0, " ", cx);
                e.finish_highlight(stale, cx);
                assert_eq!(e.highlighter.as_ref().unwrap().dropped(), 1);
                // Hold the replacement before the executor delivers it.
                e.held = Some(None);
            }
        });
        cx.run_until_parked();
        let after = editor.read_with(cx, |e, _| e.layout().visible_lines());
        assert_eq!(after.start, step * 10);
        let overlap = after.clone().filter(|row| before.contains(row)).count();
        assert_eq!(after.len() - overlap, 10);
        assert!(overlap > 0);
        // Only step two shares the previous revision and syntax window.
        let expected = [10, if step == 2 { 0 } else { overlap }];
        let frames = frames.borrow();
        let work = &frames[0];
        assert_eq!(work.text, expected);
        assert_eq!(work.gutter, expected);
        assert_eq!(work.reused, if step == 2 { overlap } else { 0 });
        assert_eq!(work.jobs, [usize::from(step != 2), 0]);
        assert_eq!(work.gap, [0, 0]);
        for extra in &frames[1..] {
            assert_eq!(extra.reused, 0);
            assert_eq!(extra.jobs, [0, 0]);
            assert_eq!(extra.gap, [0, 0]);
        }
        assert!(work.reads >= 6);
        assert!(editor.read_with(cx, |e, _| e.held.as_ref().unwrap().is_some()));
    }
    let gap = probe.take();
    assert_eq!(gap.jobs, [0, 0]);
    assert_eq!(gap.gap, [0, 0]);
    editor.update(cx, |editor, cx| {
        let output = editor.held.take().unwrap().unwrap();
        editor.finish_highlight(output, cx);
    });
    cx.run_until_parked();
    let frames = frames.borrow();
    assert_eq!(frames.iter().map(|w| w.gap[1]).sum::<usize>(), 1);
    assert_eq!(frames.iter().map(|w| w.gap[0]).sum::<usize>(), 0);
}

type First = Rc<RefCell<Option<Sample>>>;

fn observe() -> (Observer, First) {
    let first = First::default();
    let sink = first.clone();
    let observer = Observer::new(move |sample| {
        sink.borrow_mut().get_or_insert(sample);
    });
    (observer, first)
}

fn draw(first: &First, cx: &mut VisualTestContext) -> Sample {
    drop(first.take());
    cx.update(|window, cx| {
        window.refresh();
        window.draw(cx).clear(cx);
    });
    first.take().expect("mounted canvas paint")
}

pub(super) fn release(editor: &mut Editor, cx: &mut Context<Editor>) {
    editor.observation.as_mut().unwrap().deliver = false;
    let output = editor.held.take().unwrap().unwrap();
    editor.finish_highlight(output, cx);
}

fn move_to(editor: &Entity<Editor>, cx: &mut VisualTestContext, line: usize) {
    editor.update(cx, |editor, cx| {
        let target = f64::from(editor.metrics.line_height) * line as f64;
        editor.scroll_by(target - editor.scroll_top, cx);
    });
    cx.run_until_parked();
}

fn log_sample(test: &str, sample: &Sample) {
    // Write directly so a passing libtest case leaves a bounded Actions record.
    let canvas = sample.canvas.size;
    writeln!(
        std::io::stdout().lock(),
        "{test} source={:?} canvas={}x{} scale={} rows={:?} borrowed={} output={:016x}",
        sample.source,
        canvas.width.as_f32(),
        canvas.height.as_f32(),
        sample.scale,
        sample.visible,
        sample.borrowed,
        digest(&sample.rows),
    )
    .unwrap();
}

const TS: &str = "const value = 42;\n";

fn source(job: usize, start: usize) -> Option<(usize, Range<usize>)> {
    let lo = start.saturating_sub(36) * TS.len();
    Some((job, lo..(start + 72) * TS.len()))
}

#[gpui_kit::test]
fn scroll_work_prepared_source(cx: &mut TestAppContext) {
    cx.update(crate::init);
    let (other, _) = cx.add_window_view(|_, cx| {
        Editor::new(Buffer::new(&TS.repeat(300)), Some("other.ts".into()), cx)
    });
    let other_paints = Rc::new(Cell::new(0));
    let seen = other_paints.clone();
    other.update(cx, |e, _| {
        e.set_paint_probe(Some(Rc::new(move |_| seen.set(seen.get() + 1))));
    });
    let alternate = format!("{:<17}\n", "// alternate");
    let mut text = format!("{TS}{alternate}").repeat(5000);
    // No syntax spans here. Jobs with different coverage paint identical rows.
    let spaces = format!("{}\n", " ".repeat(TS.len() - 1));
    text.replace_range(6000 * TS.len()..6200 * TS.len(), &spaces.repeat(200));
    for enabled in [false, true] {
        for late in [false, true] {
            let (observer, first) = observe();
            let probe = Probe::new(std::time::Instant::now);
            let (editor, cx) = cx.add_window_view(|_, cx| {
                let mut e = Editor::new(Buffer::new(&text), Some("main.ts".into()), cx);
                e.configure_scroll_control(enabled.then(|| probe.clone()));
                e.observation = Some(observer);
                e
            });
            let initial = draw(&first, cx);
            assert_eq!(initial.source, source(1, 0));
            assert!(initial.rows[0].colors.len() > 1);
            for (job, start) in [(2, 3000), (3, 6000)] {
                editor.update(cx, |e, _| e.held = Some(None));
                move_to(&editor, cx, start);
                let before = draw(&first, cx);
                assert_eq!(before.source, source(job - 1, start - 3000));
                assert_eq!(before.visible, start..start + 36);
                assert!(before.rows.iter().all(|row| row.colors.len() == 1));

                // Drop an actual preparation. It must not publish a paint, even
                // if another editor completes work while this result is held.
                cx.update(|window, cx| {
                    let e = editor.read(cx);
                    let frame = e.frame(e.bounds.origin, WindowAppearance::Light, false, window);
                    for ((display, line, _), row) in frame.lines.iter().zip(&before.rows) {
                        assert_eq!(*display, row.display);
                        assert_eq!(line.colors, row.colors);
                    }
                    drop(frame);
                });
                let prior = other_paints.get();
                other.update(cx, |e, cx| {
                    let delta = if e.scroll_top() > 0. { -2500. } else { 2500. };
                    e.scroll_by(delta, cx);
                });
                cx.run_until_parked();
                assert!(other_paints.get() > prior);
                assert!(first.borrow().is_none());

                if enabled {
                    probe.begin(before.visible.clone());
                }
                cx.update(|window, cx| {
                    if late {
                        editor.update(cx, |e, _| {
                            e.observation.as_mut().unwrap().deliver = true;
                        });
                    } else {
                        editor.update(cx, release);
                    }
                    window.refresh();
                    window.draw(cx).clear(cx);
                });
                let painted = first.take().unwrap();
                assert_eq!(painted.serial, before.serial + 2);
                let work = probe.take();
                assert_eq!(work.reads > 0, enabled);
                assert_eq!(work.jobs, [0, usize::from(enabled)]);
                let accepted = source(job, start);
                editor.read_with(cx, |e, _| {
                    assert!(e.held.is_none());
                    assert_eq!(e.observation.as_ref().unwrap().source, accepted);
                });
                let next = draw(&first, cx);
                assert_eq!(next.source, accepted);
                let extra = draw(&first, cx);
                assert_eq!(extra.source, accepted);
                assert_eq!(extra.rows, next.rows);
                let expected = if late { &before } else { &next };
                assert_eq!(painted.source, expected.source);
                assert_eq!(painted.rows, expected.rows);
                if job == 2 {
                    assert_ne!(initial.rows[0].colors, initial.rows[1].colors);
                    for (a, b) in next.rows.iter().zip(&initial.rows) {
                        assert_eq!(a.colors, b.colors);
                        assert_eq!(a.output, b.output);
                    }
                    assert_ne!(before.rows[0].output, next.rows[0].output);
                } else {
                    assert_eq!(before.rows, next.rows);
                    assert_ne!(before.source, next.source);
                }
                if late && enabled {
                    log_sample("scroll_work_prepared_source", &painted);
                }
            }
        }
    }
}

fn assert_rows(sample: &Sample, visible: Range<usize>) {
    assert_eq!(sample.visible, visible);
    assert_eq!(sample.borrowed, 0);
    assert_eq!(sample.rows.len(), visible.len());
    for (row, index) in sample.rows.iter().zip(visible) {
        assert_eq!((row.display, row.source), (index, index));
        assert_eq!(row.gutter, Some(index + 1));
        let text = if index == 10_000 {
            String::new()
        } else {
            format!("row {index}")
        };
        assert_eq!(row.text, digest(text.as_str()));
        assert_eq!(row.bytes, text.len());
        assert_eq!(row.glyphs, text.len());
    }
}

#[gpui_kit::test]
fn scroll_work_frame_bounds(cx: &mut TestAppContext) {
    cx.update(crate::init);
    let text: String = (0..10_000).map(|i| format!("row {i}\n")).collect();
    for fixed in [false, true] {
        cx.set_global(ThemeOverride(Some(UiTheme::Light)));
        let (observer, first) = observe();
        let (editor, cx) = cx.add_window_view(|_, cx| {
            let mut e = Editor::new(Buffer::new(&text), None, cx);
            if fixed {
                e.configure_scroll_control(None);
            }
            e.observation = Some(observer);
            e
        });
        for (height, count, scale) in [(570., 37, 1.), (585., 38, 2.)] {
            cx.simulate_resize(size(px(1000.), px(height)));
            cx.simulate_scale_factor_change(scale);
            cx.run_until_parked();
            let sample = draw(&first, cx);
            assert_eq!(sample.host, cx.update(|window, _| window.bounds()));
            assert_eq!(sample.host.size, size(px(1000.), px(height)));
            let canvas = if fixed {
                size(px(800.), px(550.))
            } else {
                sample.host.size
            };
            assert_eq!(sample.canvas, Bounds::new(point(px(0.), px(0.)), canvas));
            assert_eq!(sample.scale, scale);
            assert_eq!(sample.metrics.line_height, FONT_SIZE * LINE_SPACING);
            assert_eq!(sample.metrics.cell_width, FONT_SIZE * 0.6);
            let rows = if fixed { 36 } else { count };
            assert_rows(&sample, 0..rows);
            let bottom = rows as f32 * sample.metrics.line_height;
            assert!(bottom > canvas.height.as_f32());
            assert!(bottom - sample.metrics.line_height < canvas.height.as_f32());
            log_sample("scroll_work_frame_bounds", &sample);
        }
        let rows = if fixed { 36 } else { 38 };
        let initial = draw(&first, cx);
        move_to(&editor, cx, 10);
        let overlap = draw(&first, cx);
        assert_rows(&overlap, 10..10 + rows);
        assert_eq!(initial.rows[10].text, overlap.rows[0].text);
        assert_eq!(initial.rows[10].gutter, overlap.rows[0].gutter);
        cx.cx.set_global(ThemeOverride(Some(UiTheme::Dark)));
        let dark = draw(&first, cx);
        assert_rows(&dark, overlap.visible.clone());
        for (a, b) in overlap.rows.iter().zip(&dark.rows) {
            assert_eq!(a.colors.len(), b.colors.len());
            assert_ne!(a.colors, b.colors);
            assert_ne!(a.output, b.output);
        }
        move_to(&editor, cx, 5000);
        assert_rows(&draw(&first, cx), 5000..5000 + rows);
        move_to(&editor, cx, 10_000);
        let eof = draw(&first, cx);
        assert_rows(&eof, 10_000..10_001);
        log_sample("scroll_work_frame_bounds", &eof);
    }

    let (observer, first) = observe();
    let (editor, cx) = cx.add_window_view(|_, cx| {
        let mut e = Editor::new(Buffer::new(&"a".repeat(5 << 20)), None, cx);
        e.configure_scroll_control(None);
        e.observation = Some(observer);
        e
    });
    let cells = editor.read_with(cx, |e, _| e.layout().cells_in(800.));
    assert!((1..128).contains(&cells));
    let long = draw(&first, cx);
    assert_eq!(long.visible, 0..1);
    let row = &long.rows[0];
    assert_eq!(row.bytes, cells);
    assert_eq!(row.text, digest("a".repeat(cells).as_str()));
    assert_eq!(row.gutter, Some(1));
    assert!((1..=cells).contains(&row.glyphs));
}

#[gpui_kit::test]
fn scroll_work_cached_final_row(cx: &mut TestAppContext) {
    cx.update(crate::init);
    let (editor, cx) = super::tests::open(cx, &"row\n".repeat(10), None);
    cx.run_until_parked();
    let probe = Probe::new(std::time::Instant::now);
    let frames = Rc::new(RefCell::new(Vec::new()));
    editor.update(cx, |e, cx| {
        let before = e.layout().visible_lines();
        assert_eq!(before, 0..11);
        probe.begin(before);
        e.work = Some(probe.clone());
        let seen = frames.clone();
        e.set_paint_probe(Some(Rc::new(move |_| {
            seen.borrow_mut().push(probe.take());
        })));
        e.scroll_by(f64::from(e.layout().metrics.line_height) * 10., cx);
    });
    cx.run_until_parked();
    let after = editor.read_with(cx, |e, _| e.layout().visible_lines());
    assert_eq!(after, 10..11);
    let frames = frames.borrow();
    let work = &frames[0];
    assert_eq!(work.text, [0, 0]);
    assert_eq!(work.gutter, [0, 0]);
    assert_eq!(work.reused, 1);
    assert!(work.reads >= 6);
}

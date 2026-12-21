
// Controlled schedule only. The last line has ink, so using the newest
// highlighter at paint would change both its palette and its glyph output.
#[gpui_kit::test]
fn live_playback_delivery(cx: &mut TestAppContext) {
    use crate::tape::{self, Event as E, Position, Request};
    use crate::recorder::Event;
    use std::time::Instant;

    cx.update(crate::init);
    let path = std::env::var("REUSE_PATH").unwrap();
    let mut last = Vec::new();
    for early in [false, true] {
        let text = "word\n".repeat(10_000) + "word";
        let (editor, cx) = super::tests::open(cx, &text, None);
        cx.simulate_resize(size(px(1000.), px(800.)));
        cx.run_until_parked();
        let appearance = cx.update(|window, cx| storm_ui::Theme::effective(window.appearance(), cx).appearance());
        let plain = EditorColors::for_appearance(appearance).text;
        let ink = token_color(&syntax_theme(appearance), TokenKind::Keyword);
        assert_ne!(plain, ink);

        let jobs = [
            Request { id: 1, revision: 0, window: 0..360, parent: 0 },
            Request { id: 2, revision: 0, window: 20..560, parent: 0 },
            Request { id: 3, revision: 0, window: 220..760, parent: 0 },
            Request { id: 4, revision: 1, window: 49850..50004, parent: 3 },
            Request { id: 5, revision: 2, window: 49850..50004, parent: 4 },
        ];
        let view = |i: usize| {
            let job = &jobs[i - 1];
            [job.id, job.window.start as u64, job.window.end as u64, 0, 0, 0]
        };
        let receive = |i: usize| {
            let job = &jobs[i - 1];
            let start = if i == 5 { 50000 } else { job.window.start };
            let runs = (i != 3).then(|| vec![(start..start+4, TokenKind::Keyword)]);
            E::Receive(job.id, JobOutput::playback(job, runs))
        };
        let mut events = Vec::new();
        let mut add = |step, stage, event| {
            events.push((Position { index: events.len(), step, stage }, event));
        };
        add(0, "initial", E::Request(jobs[0].clone()));
        add(0, "initial", receive(1));
        add(0, "initial", E::Decision(1, 0, "accepted", false));
        add(0, "initial", E::Invalidate(1, true));
        add(0, "initial", E::Initial(view(1)));
        for step in 1..=1001 {
            add(step - 1, "gap", E::Dispatch);
            if !matches!(step, 1 | 4 | 8 | 999..=1001) {
                add(step, "dispatch", E::Miss);
                continue;
            }
            add(step, "dispatch", E::Prepaint);
            if step == 4 || step == 8 {
                add(step, "prepaint", E::Request(jobs[if step == 4 { 1 } else { 2 }].clone()));
            }
            for before in [true, false] {
                if (step == 4 && before) || (step == 1000 && before == early) {
                    let i = if step == 4 { 2 } else { 5 };
                    add(step, "prepaint", receive(i));
                    add(step, "prepaint", E::Decision(i as u64, if i == 2 { 0 } else { 2 }, "accepted", false));
                    add(step, "prepaint", E::Invalidate(i as u64, true));
                }
                if before && step != 1001 {
                    add(step, "prepaint", E::Enter("preparation"));
                    add(step, "prepaint", E::Leave("preparation"));
                }
            }
            add(step, "prepaint", E::Paint);
            let source = if step == 1 { 1 } else if step == 1001 || (step == 1000 && early) { 5 } else { 2 };
            add(step, "paint", E::Painted(view(source)));
            if step == 999 {
                for (id, outcome) in [(3, "cancelled"), (4, "stale")] {
                    add(step, "gap", E::Cancel(id));
                    add(step, "gap", receive(id as usize));
                    add(step, "gap", E::Decision(id, id - 2, outcome, true));
                    add(step, "gap", E::Request(jobs[id as usize].clone()));
                    add(step, "gap", E::Invalidate(id, false));
                }
            }
        }
        add(1001, "gap", E::Clamp(0));
        live::playback::install(tape::script(events), false);
        live::install(false, None, || panic!("wall off"), || panic!("cpu off"));
        let step = Rc::new(std::cell::Cell::new(0));
        editor.update(cx, |e, cx| {
            e.configure_scroll_control(None);
            e.highlighter = Some(Highlighter::new(Language::TypeScript));
            let current = step.clone();
            e.set_paint_probe(Some(Rc::new(move |_| {
                if live::moving() { live::painted((current.get() != 1001).then(Instant::now)); }
            })));
            cx.notify();
        });
        cx.run_until_parked();
        live::initial();
        for target in [1, 4, 8, 999, 1000, 1001] {
            editor.update(cx, |e, cx| {
                if target == 1000 {
                    for replacement in ["a", "b"] {
                        e.edit_buffer(0..1, replacement, cx);
                        e.playback_delivery(cx);
                    }
                    let h = e.highlighter.as_ref().unwrap();
                    assert_eq!((h.dropped(), h.cancelled(), h.is_running()), (2, 1, true));
                }
                while step.get() < target {
                    step.set(step.get() + 1);
                    live::dispatch(Instant::now());
                    e.scroll_by(f64::from(e.metrics.line_height) * 10., cx);
                    if step.get() != target { live::miss(); }
                }
                assert_eq!(e.layout().visible_lines().start, (target * 10).min(10000));
                if target == 1001 { cx.notify(); }
            });
            cx.run_until_parked();
            assert!(!live::moving());
        }
        live::inspect(|events| {
            assert!(!events.iter().any(|e| matches!(e, Event::Start(_) | Event::Finish(..))));
            let views: Vec<_> = events.iter().filter_map(|e| match e {
                Event::Painted(v) => Some(*v), _ => None,
            }).collect();
            assert_eq!(views.len(), 6);
            assert_eq!(views[0][4], if path == "R" { 26 } else { 0 });
            if path != "R" { assert!(views.iter().all(|v| v[4] == 0)); }
            CHECK_SELECTION
            let (moving, clamp) = (views[4], views[5]);
            assert_eq!([moving[0], clamp[0]], [if early { 5 } else { 2 }, 5]);
            let palette = |color| scroll_frame::digest((10000usize, vec![(4usize, color)]));
            assert_eq!(moving[3], palette(if early { ink } else { plain }));
            assert_eq!(clamp[3], palette(ink));
            assert_eq!(moving[5] == clamp[5], early);
            let output = scroll_frame::END_INK.take();
            assert_eq!(output.len(), 2);
            assert!(output.iter().all(|(glyphs, _)| *glyphs == 4));
            assert_eq!(output[0].1 == output[1].1, early);
            last.push((clamp[5], output[1].1));
        });
        editor.update(cx, |e, _| {
            assert!(e.highlight_task.is_none());
            e.set_paint_probe(None);
            e.scroll_control = false;
        });
        let _ = live::freeze();
        live::reset_playback();
    }
    assert_eq!(last[0], last[1]);
}

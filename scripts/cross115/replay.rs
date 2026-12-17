
// Included in editor.rs only on Actions. No native drawing, sleeps or timing.
#[cfg(test)]
mod cross115 {
    use super::*;
    use gpui_kit::TestAppContext;
    use std::io::Write;

    #[gpui_kit::test]
    fn replay_recorded_scroll(cx: &mut TestAppContext) {
        let root = PathBuf::from(std::env::var_os("CROSS_ROOT").unwrap());
        let tag = std::env::var("CROSS_TAG").unwrap();
        let side = std::env::var("CROSS_SIDE").unwrap();
        let text = std::fs::read_to_string(root.join("10000.ts")).unwrap();
        let trace = std::fs::read_to_string(root.join(format!("{tag}.events"))).unwrap();
        let file = std::fs::File::create_new(root.join(format!("{tag}.{side}.out"))).unwrap();
        let mut out = std::io::BufWriter::new(file);
        assert!(text.bytes().all(|b| b == b'\n' || (32..127).contains(&b)));
        let editor = cx.new(|cx| Editor::new(Buffer::new(&text), Some("10000.ts".into()), cx));
        editor.update(cx, |e, _| {
            let rope = e.buffer().rope().clone();
            assert_eq!(rope.len_lines(), 10001);
            assert_eq!(e.left, 0);
            assert_eq!(e.highlighter.as_ref().unwrap().language(), Language::TypeScript);
            writeln!(out, "font {:?} {}", e.font.family, e.font.size).unwrap();
            let mut pending = None;
            let mut held = None;
            let mut last_accepted = 0;
            let mut active = 0;
            let mut rows = 0;
            for (index, line) in trace.lines().enumerate() {
                let mut words = line.split_whitespace();
                let event = words.next().unwrap();
                let phase = words.next().unwrap();
                let job: usize = words.next().unwrap().parse().unwrap();
                let f: Vec<usize> = words.map(|w| w.parse().unwrap()).collect();
                let h = e.highlighter.as_mut().unwrap();
                match event {
                    "request" => {
                        let visible = f[0]..f[1];
                        let before = h.cross_coverage();
                        writeln!(out, "coverage {index} {phase} {visible:?} {before:?} {last_accepted}").unwrap();
                        out.flush().unwrap();
                        assert_eq!(&before[..], &f[2..]);
                        assert!(visible.start <= visible.end && visible.end <= rope.len_lines());
                        let incoming = h.request(&rope, visible.clone());
                        writeln!(out, "launch {index} {}", incoming.is_some()).unwrap();
                        out.flush().unwrap();
                        if let Some(next) = incoming {
                            assert!(pending.is_none() && held.is_none() && active == 0);
                            pending = Some(next);
                        }
                        // A resync runs inside finish_highlight, without drawing a row.
                        // Other requests outside a measured frame are probes of styling
                        // inputs only. No horizontal metrics were saved. All fixture
                        // characters are single-cell ASCII, so every clipped text and
                        // color prefix is determined by this full-row comparison.
                        if phase != "resync" {
                            for (line, styled) in e.styled_rows(&rope, visible, usize::MAX) {
                                let StyledLine { text, runs } = styled;
                                assert_eq!(text.len(), runs.iter().map(|r| r.0).sum::<usize>());
                                let gutter = (line + 1).to_string();
                                writeln!(out, "shape {index} {line} {} {text:?} {} {gutter:?}",
                                         text.len(), gutter.len()).unwrap();
                                writeln!(out, "styles {index} {line} {runs:?}").unwrap();
                                rows += 1;
                            }
                        }
                    }
                    "enqueue" => {
                        let query = pending.as_ref().unwrap().cross_query();
                        writeln!(out, "query {index} {job} {query:?}").unwrap();
                        out.flush().unwrap();
                        assert_eq!(&query[..], &f[..]);
                        assert_eq!(active, 0);
                        active = job;
                    }
                    "worker" => {
                        assert_eq!(active, job);
                        assert!(held.is_none());
                        held = Some(pending.take().unwrap().run());
                    }
                    "completed" | "deliver" => {
                        assert_eq!(active, job);
                        assert!(held.is_some() && h.is_running());
                    }
                    "accept" => {
                        assert_eq!(active, job);
                        let result = held.take().unwrap();
                        assert!(f[0] == 1 && h.accepts(&result) && h.finish(result));
                        active = 0;
                        last_accepted = job;
                        writeln!(out, "delivered {index} {job} {:?}", h.cross_coverage()).unwrap();
                        writeln!(out, "spans {index} {job} {:?}", h.spans()).unwrap();
                    }
                    "returned" | "dispatch" | "moved" | "painted" | "cut" => (),
                    _ => panic!("unknown edge {event}"),
                }
            }
            let h = e.highlighter.as_ref().unwrap();
            assert!(pending.is_none() && held.is_none() && !h.is_running());
            assert_eq!((h.dropped(), h.cancelled()), (0, 0));
            writeln!(out, "done {last_accepted} {rows}").unwrap();
            out.flush().unwrap();
        });
    }
}

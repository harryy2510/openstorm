
// Included in highlight.rs only in the two disposable Actions checkouts.
#[test]
fn t115_ordinal() {
    // The pinned storm-perf::session::source function is appended alongside this test.
    let text = source(10_000);
    let rope = Rope::from_str(&text);
    assert_eq!(rope.len_lines(), 10_001);
    let mut h = Highlighter::for_path(Path::new("10000.ts")).unwrap();
    assert_eq!(h.language(), Language::TypeScript);
    let stride: usize = std::env::var("STRIDE").unwrap().parse().unwrap();
    assert!(matches!(stride, 1 | 9));
    let mut held: Option<JobOutput> = None;

    // Replay the matched T121 canvas. One sync per viewport, plus the immediate
    // resync in finish_highlight. Run the real job synchronously but withhold
    // its output from finish until a fixed ordinal, independent of wall time.
    for i in 0..=1000usize {
        let start = 10 * i;
        let end = (start + 36).min(rope.len_lines());
        eprintln!("T115 view {i} {start} {end}");
        let mut phase = "view";
        loop {
            let running = h.is_running();
            assert_eq!(running, held.is_some());
            let visible = start..end;
            let need = visible_bytes(&rope, &visible);
            let decision = match h.request(&rope, visible) {
                Some(job) => {
                    assert!(!running);
                    assert_eq!(job.language, Language::TypeScript);
                    let [window] = job.window.ranges() else { panic!("expected one range") };
                    assert!(window.start <= need.start && window.end >= need.end);
                    eprintln!("T115 window {i} {phase} {} {}", window.start, window.end);
                    held = Some(job.run());
                    "launch"
                }
                None if running => "running",
                None => {
                    assert!(!h.disabled && h.covered.covers(&need));
                    "covered"
                }
            };
            eprintln!("T115 request {i} {phase} {} {} {decision}", need.start, need.end);
            // Settle first highlight before advancing. Drain any final resync
            // after the clamped viewport, recording it at the same ordinal.
            if i != 1000 && (i % stride != 0 || phase == "resync") {
                break;
            }
            let Some(output) = held.take() else { break };
            assert!(h.accepts(&output));
            assert!(h.finish(output));
            eprintln!("T115 accept {i} {}", h.spans().len());
            phase = "resync";
        }
    }
    assert!(held.is_none() && !h.is_running());
    assert_eq!((h.dropped(), h.cancelled()), (0, 0));
    eprintln!("T115 done {stride}");
}

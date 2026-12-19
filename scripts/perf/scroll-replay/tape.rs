// Included under highlight in the three disposable builds.
pub mod tape {
    use super::*;
    use std::{cell::RefCell, collections::VecDeque, hash::{Hash, Hasher}};

    // Request ordinal, dispatch ordinal, source (0 prepaint, 1 follow-up),
    // document version and requested byte window. Then release gap and actual runs.
    type Request = [usize; 6];
    pub type Entry = (Request, usize, Vec<[usize; 3]>);
    type Prepared = (Request, usize, JobOutput);

    #[derive(Default)]
    struct State {
        installed: bool,
        input: Option<VecDeque<Prepared>>,
        pending: Option<Request>,
        ready: Option<(usize, JobOutput)>,
        gap: usize,
        releasing: bool,
        runs: usize,
        accepted: Vec<Entry>,
        paints: Vec<[u64; 5]>,
        borrowed: usize,
    }

    thread_local! { static STATE: RefCell<State> = RefCell::default(); }

    pub fn preload(entries: Option<Vec<Entry>>, bytes: usize) {
        let input = entries.map(|rows| {
            assert!((1..=1002).contains(&rows.len()));
            let mut last = None;
            let mut runs = 0;
            rows.into_iter().enumerate().map(|(i, (r, gap, spans))| {
                let [id, at, source, rev, start, end] = r;
                assert_eq!(id, i + 1);
                assert!(source <= 1 && rev == 0 && start < end && end <= bytes);
                assert!(end - start <= MAX_WINDOW_BYTES && gap <= 1001);
                if let Some(prev) = last {
                    assert!(at > 0 && at >= prev && gap > at && (source == 0 || at == prev));
                } else {
                    assert_eq!((at, source, start, gap), (0, 0, 0, 0));
                }
                last = Some(gap);
                runs += spans.len();
                assert!(!spans.is_empty() && runs <= 1_000_000);
                let mut cursor = start;
                let result = spans.into_iter().map(|[a, b, k]| {
                    assert!(cursor <= a && a < b && b <= end);
                    cursor = b;
                    HighlightSpan { range: a..b, kind: TokenKind::ALL[k] }
                }).collect();
                (r, gap, JobOutput { tree: None, version: rev as u64,
                    window: Windows::One(start..end), result: Ok(result) })
            }).collect()
        });
        STATE.with_borrow_mut(|s| *s = State { installed: true, input, ..State::default() });
    }

    pub(crate) fn request(job: &Job) -> Option<usize> {
        STATE.with_borrow_mut(|s| {
            assert!(s.installed, "dispatch before tape installation");
            let [w] = job.window.ranges() else { panic!("ambiguous window") };
            let id = s.accepted.len() + 1;
            let r = [id, s.gap, s.releasing as usize, job.version as usize, w.start, w.end];
            assert!(s.pending.replace(r).is_none() && id <= 1002);
            if let Some(queue) = &mut s.input {
                assert_eq!(queue.front().unwrap().0, r);
                None
            } else {
                Some(id)
            }
        })
    }

    pub(crate) fn live(id: usize, output: JobOutput) {
        STATE.with_borrow_mut(|s| {
            assert!(s.input.is_none() && s.pending.unwrap()[0] == id);
            assert!(s.ready.replace((id, output)).is_none());
        });
    }

    pub(crate) fn advance(started: bool) -> Option<JobOutput> {
        STATE.with_borrow_mut(|s| {
            if started { s.gap += 1; }
            assert!(s.gap <= 1001 && !s.releasing);
            let result = if let Some(q) = &mut s.input {
                let (r, gap, _) = q.front()?;
                if *gap == 0 && s.pending.is_none() { return None; }
                assert!(*gap >= s.gap);
                if *gap != s.gap { return None; }
                assert_eq!(Some(*r), s.pending);
                q.pop_front().unwrap().2
            } else {
                s.ready.take()?.1
            };
            s.releasing = true;
            Some(result)
        })
    }

    pub(crate) fn accepted(h: &Highlighter) {
        STATE.with_borrow_mut(|s| {
            let r = s.pending.take().unwrap();
            assert!(s.releasing && !h.disabled && !h.running && h.version as usize == r[3]);
            assert_eq!(h.covered.ranges(), &[r[4]..r[5]]);
            s.runs += h.spans.len();
            assert!(s.runs <= 1_000_000);
            s.accepted.push((r, s.gap, h.spans.iter().map(|x|
                [x.range.start, x.range.end, x.kind as usize]).collect()));
        });
    }

    pub(crate) fn released() { STATE.with_borrow_mut(|s| s.releasing = false); }
    pub(crate) fn borrow_row() { STATE.with_borrow_mut(|s| s.borrowed += 1); }

    pub(crate) fn painted<'a>(rows: impl Iterator<Item=(usize, &'a [(usize, gpui_kit::Hsla)])>) {
        STATE.with_borrow_mut(|s| {
            let Some((r, _, _)) = s.accepted.last() else { return };
            let mut h = std::hash::DefaultHasher::new();
            for (i, colors) in rows {
                (i, colors.len()).hash(&mut h);
                for (n, c) in colors {
                    (n, [c.h, c.s, c.l, c.a].map(f32::to_bits)).hash(&mut h);
                }
            }
            let sample = [s.gap as u64, r[0] as u64, r[4] as u64, r[5] as u64, h.finish()];
            if let Some(old) = s.paints.last().filter(|v| v[0] == sample[0]) {
                assert_eq!(old, &sample);
            } else {
                assert!(s.paints.len() < 1002);
                s.paints.push(sample);
            }
        });
    }

    #[test]
    #[should_panic(expected = "dispatch before tape installation")]
    fn replay_scroll_delivery_requires_installation() {
        let rope = Rope::from_str("let a = 1;");
        let mut h = Highlighter::new(Language::TypeScript);
        let job = h.request(&rope, 0..1).unwrap();
        request(&job);
    }

    #[test]
    fn replay_scroll_delivery_rejects_live_and_wrong_window() {
        let rope = Rope::from_str("let a = 1;");
        let mut h = Highlighter::new(Language::TypeScript);
        let job = h.request(&rope, 0..1).unwrap();
        let entry = ([1, 0, 0, 0, 0, rope.len_bytes()], 0, vec![[0, 3, 0]]);
        let mut wrong = entry.clone();
        wrong.0[5] -= 1;
        preload(Some(vec![wrong]), rope.len_bytes());
        assert!(std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| request(&job))).is_err());
        preload(Some(vec![entry.clone()]), rope.len_bytes());
        assert!(request(&job).is_none());
        assert!(std::panic::catch_unwind(|| live(1, JobOutput {
            tree: None, version: 0, window: Windows::One(0..10), result: Ok(vec![]),
        })).is_err());
        assert!(h.finish(advance(false).unwrap()));
        accepted(&h);
        released();
        for _ in 1..=1001 { assert!(advance(true).is_none()); }
        assert_eq!(finish().0, vec![entry]);
    }

    pub fn finish() -> (Vec<Entry>, Vec<[u64; 5]>, usize) {
        let s = STATE.take();
        assert_eq!(s.gap, 1001);
        assert!(s.pending.is_none() && s.ready.is_none() && !s.releasing);
        assert!(s.input.is_none_or(|q| q.is_empty()));
        (s.accepted, s.paints, s.borrowed)
    }
}

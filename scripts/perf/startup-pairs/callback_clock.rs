// Fixed slots in causal order. A bad observation never stops the perf protocol.
use std::io;
use std::time::Instant;

#[derive(Clone, Copy)]
enum Point {
    Registration,
    FirstEntry,
    FrameBefore,
    FrameAfter,
    Nested,
    SecondEntry,
    AnnouncementBefore,
    AnnouncementAfter,
}

struct Timeline {
    origin: Instant,
    offsets: [u64; 8],
    next: usize,
}

impl Timeline {
    fn new(origin: Instant) -> Self {
        Self {
            origin,
            offsets: [0; 8],
            next: Point::Registration as usize + 1,
        }
    }

    fn mark(&mut self, point: Point, now: Instant) {
        let ns = now.checked_duration_since(self.origin)
            .and_then(|d| u64::try_from(d.as_nanos()).ok());
        if self.next != point as usize || ns < Some(self.offsets[self.next - 1]) {
            self.next = usize::MAX;
            return;
        }
        self.offsets[self.next] = ns.unwrap();
        self.next += 1;
    }

    fn complete(self) -> Option<[u64; 8]> {
        (self.next == self.offsets.len()).then_some(self.offsets)
    }

    fn emit(&mut self, before: Point, after: Point, mut clock: impl FnMut() -> Instant,
            write: impl FnOnce() -> io::Result<()>) {
        self.mark(before, clock());
        let result = write();
        self.mark(after, clock());
        if result.is_err() {
            self.next = usize::MAX;
        }
    }
}

#[cfg(test)]
mod controls {
    use super::*;
    use std::time::Duration;

    #[test]
    fn startup_callback_clock() {
        use Point::*;
        let start = Instant::now();
        let points = [FirstEntry, FrameBefore, FrameAfter, Nested, SecondEntry,
                      AnnouncementBefore, AnnouncementAfter];
        let sample = |times: [u64; 7], skip: Option<usize>| {
            let mut t = Timeline::new(start);
            for (i, point) in points.into_iter().enumerate() {
                if skip != Some(i) {
                    t.mark(point, start + Duration::from_nanos(times[i]));
                }
            }
            t.complete()
        };
        assert_eq!(sample([0; 7], None), Some([0; 8]));
        for i in 0..7 {
            assert_eq!(sample([0; 7], Some(i)), None);
            let mut times = [2; 7];
            times[i] = 1;
            if i > 0 {
                assert_eq!(sample(times, None), None);
            }
        }
        let mut t = Timeline::new(start);
        t.mark(FirstEntry, start - Duration::from_nanos(1));
        assert_eq!(t.next, usize::MAX);
        let mut t = Timeline::new(start);
        t.mark(FirstEntry, start);
        t.emit(FrameBefore, FrameAfter, || start, || Err(io::Error::other("write")));
        for point in points.into_iter().skip(3) {
            t.mark(point, start);
        }
        assert_eq!(t.complete(), None);
    }
}

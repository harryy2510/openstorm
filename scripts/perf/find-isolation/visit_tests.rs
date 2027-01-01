
fn resolution() -> i128 { 1 }

// The same injected helpers, driven with T137's scripted CPU and wall clocks.
#[test]
fn isolated_visit_clocks() {
    struct Attempts(usize);
    impl Read for Attempts {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            event(if buf.len() == 1 { 'e' } else { 'r' });
            self.0 += 1;
            match self.0 {
                1 | 2 | 4 => Err(io::ErrorKind::Interrupted.into()),
                3 => b"nee".as_slice().read(buf),
                5 => b"d".as_slice().read(buf),
                6 => Err(io::ErrorKind::PermissionDenied.into()),
                _ => panic!("unexpected retry"),
            }
        }
    }
    let now = Instant::now();
    assert_eq!(elapsed(now, now), 0);
    assert_eq!(elapsed(now + Duration::from_secs(1), now), -1);
    let p = Path::new("fixture/Component42.tsx");
    for tid in [0, 1] {
        DATA.set(Buffer { tid, ..Default::default() });
        let len = metadata(p, |n| *n, || { event('m'); Ok(3) }).unwrap();
        outer(1, Duration::from_nanos(107));
        let mut f = open(p, || { event('o'); Ok(Attempts(0)) }).unwrap();
        outer(1, Duration::ZERO);
        let mut buf = [0; 4];
        for _ in 0..2 {
            assert_eq!(read(1, &mut f, &mut buf).unwrap_err().kind(), io::ErrorKind::Interrupted);
        }
        assert_eq!(read(1, &mut f, &mut buf).unwrap(), len);
        assert_eq!(read(2, &mut f, &mut buf[len..]).unwrap_err().kind(), io::ErrorKind::Interrupted);
        assert_eq!(read(2, &mut f, &mut buf[len..]).unwrap(), 1);
        assert_eq!(buf, *b"need");
        assert_eq!(read(2, &mut f, &mut buf[len..]).unwrap_err().kind(), io::ErrorKind::PermissionDenied);
        assert_eq!(f.0, 6);
        assert!(open::<()>(p, || { event('o'); Err(io::Error::from_raw_os_error(5)) }).is_err());
        assert!(metadata::<()>(p, |_| unreachable!(), || {
            event('m');
            Err(io::Error::from_raw_os_error(2))
        }).is_err());
        let b = DATA.take();
        let events: String = EVENTS.take().into_iter().collect();
        let operations = "morrreeeom";
        if tid == 0 {
            assert_eq!(events, operations);
            assert!(b.rows.is_empty());
            continue;
        }
        assert_eq!(events, operations.chars().map(|op| format!("cw{op}wc")).collect::<String>());
        assert_eq!(b.rows.len(), operations.len());
        assert_eq!(b.rows[0][13], 107);
        assert_eq!(b.rows[1][13], 0);
        assert_eq!(b.rows[0][14], 0);
        assert_eq!(b.rows[1][14], 70);
        assert_eq!(b.rows[2][14], 100);
        for (i, expected) in [
            [3,0,3,0], [0,0,0,0], [1,4,-1,-2], [1,4,-1,-2], [1,4,3,0],
            [2,1,-1,-2], [2,1,1,0], [2,1,-1,-1], [0,0,-1,5], [3,0,-1,2]
        ].iter().enumerate() {
            let r = b.rows[i];
            assert_eq!(&r[..2], &[if i == 9 { 2 } else { 1 }, 42]);
            assert_eq!(&r[2..6], expected);
            let base = (i as i128 + 1) * 10_000;
            assert_eq!(&r[7..10], &[base, 2 * base, 0]);
            match i {
                1 => assert_eq!(&r[6..13], &[0, 20000, 40000, 0, 20000, 40000, 0]),
                7 => assert_eq!(&r[10..13], &[0, 0, 9]),
                _ => assert_eq!(&r[10..13], &[base + 1000, 2 * base + 3000, 0]),
            }
            if i != 1 { assert_eq!(r[6], 30 + i as i128); }
        }
    }
    // A caller cancelling during the lookup must see the original result
    // and may stop before open. The observer never initiates the next call.
    for tid in [0, 1] {
        let cancel = cancel::Cancel::new();
        DATA.set(Buffer { tid, ..Default::default() });
        let result = metadata(p, |n| *n, || {
            event('m');
            cancel.cancel();
            Ok(17)
        });
        assert_eq!(result.unwrap(), 17);
        assert!(cancel.is_cancelled());
        assert_eq!(DATA.take().rows.len(), tid as usize);
        let events: String = EVENTS.take().into_iter().collect();
        assert_eq!(events, if tid == 1 { "cwmwc" } else { "m" });
    }
    DATA.set(Buffer { tid: 1, rows: vec![[0; 15]; LIMIT], ..Default::default() });
    assert_eq!(metadata(p, |n| *n, || Ok(42)).unwrap(), 42);
    outer(2502, Duration::ZERO);
    let b = DATA.take();
    assert!(b.overflow && b.rows.len() == 10004 && EVENTS.take().is_empty());
}

// Exercise the actual emitter with an offline, fully numeric T146 log.
#[test]
fn isolated_visit_records() {
    let source = std::fs::read_to_string("input").unwrap();
    let mut lines = source.lines();
    let ids: Vec<usize> = lines.next().unwrap().split_whitespace().map(|n| n.parse().unwrap()).collect();
    let logs: Vec<_> = lines.map(str::to_owned).collect();
    for enabled in [true, false] {
        let mut b = Buffer { tid: enabled as u64, ..Default::default() };
        if enabled {
            for (i, &id) in ids.iter().enumerate() {
                let name = if id % 500 == 250 { "NeedleToken" } else { "value" };
                let n = format!("export const {name} = () => 'Component {id}';\n").len() as i128;
                for (op, requested, returned) in [(3,0,n), (0,0,0), (1,n+1,n), (2,1,0)] {
                    let cpu = 100_000_000 + b.rows.len() as i128 * 1000;
                    let gap = if b.rows.is_empty() { 0 } else { 3500 };
                    b.rows.push([i as i128 + 1, id as i128, op, requested, returned, 0,
                                 op, cpu, 2 * cpu, 0, cpu + 1000, 2 * cpu + 2000, 0, 3001, gap]);
                }
            }
        }
        let mode = if enabled { "on" } else { "off" };
        let dest = Path::new(mode);
        let files: Vec<_> = ids.iter().chain([&99999]).map(|id| {
            Entry(format!("secret/Component{id}.tsx"))
        }).collect();
        for attempt in 0..2 {
            DATA.set(Buffer { tid: b.tid, rows: b.rows.clone(), ..Default::default() });
            hit(files[2500].relative_path(), 1);
            returned(Duration::from_nanos(42));
            let result = write_sample(&files, dest, mode, &logs);
            if attempt == 0 {
                result.unwrap();
            } else {
                assert_eq!(result.unwrap_err().kind(), io::ErrorKind::AlreadyExists);
            }
        }
    }
}

struct Entry(String);
impl Entry {
    fn relative_path(&self) -> &Path { Path::new(&self.0) }
}

struct Summary { cancelled: bool, truncated: bool, total_results: usize }
struct Cost { total: Duration }
struct Stages { metadata: Duration, open: Cost, initial_read: Cost, eof_check: Cost, open_read: Duration }
struct Sample<'a> { summary: Summary, stages: Stages, lines: &'a [String] }
impl Sample<'_> {
    fn log(self, mut log: impl FnMut(String)) {
        for line in self.lines { log(line.clone()); }
    }
}

// Exercise the injected post-measurement code with one extra snapshot entry.
fn write_sample(files: &[Entry], dest: &Path, mode: &str, logs: &[String]) -> io::Result<()> {
    use crate as isolated;
    let ticket = 7;
    let time = 40000_u64;
    let total = Duration::from_nanos(2501 * 3001);
    let sample = Sample {
        summary: Summary { cancelled: true, truncated: false, total_results: 1 },
        stages: Stages {
            metadata: total, open: Cost { total }, initial_read: Cost { total },
            eof_check: Cost { total }, open_read: total * 3,
        },
        lines: &logs[1..],
    };
    let record = logs[0].clone();
    let mut logged = vec![record.clone()];
    let mut log = |line| logged.push(line);
    include!("finish_block.rs");
    assert_eq!(logged, logs);
    Ok(())
}

#[test]
fn isolated_visit_records_limit() {
    let dest = Path::new("too-large");
    DATA.set(Buffer { hit: Some((10250, 1)), ..Default::default() });
    returned(Duration::ZERO);
    let logs = ["0".repeat(4 << 20), String::new(), String::new()];
    let err = finish(dest, 1, false, &[0; 2501], [0; 9], &logs).unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::Other);
    assert!(!dest.exists());
}

// Compile the patched Probe in this module. Keep observer clocks separate
// from the engine's diagnostic clock and its cfg(test) control-flow events.
mod retries {
    use super::*;
    use crate as storm_open_clock;
    use cancel::Cancel;
    const SMALL_FILE_BYTES: usize = 8192;
    struct Searcher;
    struct Collector<'a> { cancel: &'a Cancel, matcher: () }
    #[derive(Debug, PartialEq, Eq)]
    enum Event { Open, ReadSource, Lookahead, Slice, Stream }
    thread_local! {
        static FLOW: RefCell<Vec<Event>> = RefCell::default();
    }
    fn observe(e: Event) { FLOW.with_borrow_mut(|events| events.push(e)); }
    mod cancellation {
        pub fn opened<R>(reader: &mut R) -> &mut R { reader }
    }

    include!("retry_probe.rs");

    #[derive(Clone, Copy, PartialEq, Eq, Debug)]
    enum Stop { Recover, CancelAt(usize), FailAt(usize) }

    struct Attempts {
        cancel: Cancel,
        stop: Stop,
        eof: bool,
        attempt: usize,
    }

    impl Read for Attempts {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            self.attempt += 1;
            let i = self.attempt;
            assert!(!self.cancel.is_cancelled());
            assert_eq!(CLOCK_READS.get(), 2 * i as u64 + 1);
            assert_eq!(buf.len(), if i <= 3 { 4 } else { 1 });
            event(if i <= 3 { 'r' } else { 'e' });
            if self.stop == Stop::CancelAt(i) { self.cancel.cancel(); }
            if self.stop == Stop::FailAt(i) { return Err(io::ErrorKind::PermissionDenied.into()); }
            match i {
                1 | 2 | 4 | 5 => Err(io::ErrorKind::Interrupted.into()),
                3 => b"nee".as_slice().read(buf),
                6 if self.eof => Ok(0),
                6 => b"d".as_slice().read(buf),
                _ => panic!("read past final attempt"),
            }
        }
    }

    fn exercise(stop: Stop, eof: bool) {
        let last = match stop {
            Stop::Recover => 6,
            Stop::CancelAt(i) | Stop::FailAt(i) => i,
        };
        let mut expected = [
            [0,0,0,0], [1,4,-1,-2], [1,4,-1,-2], [1,4,3,0],
            [2,1,-1,-2], [2,1,-1,-2], [2,1,if eof { 0 } else { 1 },0],
        ];
        if let Stop::FailAt(i) = stop {
            expected[i][2..].copy_from_slice(&[-1, -1]);
        }
        let bytes = if last < 3 || stop == Stop::FailAt(3) { 0 }
                    else if last == 6 && !eof && stop != Stop::FailAt(6) { 4 }
                    else { 3 };
        for tid in [0, 1] {
            DATA.set(Buffer { tid, visit: 1, file: 42, ..Default::default() });
            CLOCK_READS.set(0);
            let mut s = FindStages { visited: 1, ..Default::default() };
            let mut probe = Probe { stages: Some(&mut s) };
            let cancel = Cancel::new();
            let mut sink = Collector { cancel: &cancel, matcher: () };
            let mut buf = [0; 4];
            let path = Path::new("Component42.tsx");
            let result = run(&mut probe, path, |p| {
                assert_eq!(path, p);
                assert_eq!(CLOCK_READS.get(), 1);
                event('o');
                Ok(Attempts { cancel: cancel.clone(), stop, eof, attempt: 0 })
            }, &mut buf, &mut sink);
            match stop {
                Stop::Recover => result.unwrap(),
                Stop::CancelAt(_) => assert_eq!(result.unwrap_err().to_string(), "find cancelled"),
                Stop::FailAt(_) => assert_eq!(result.unwrap_err().kind(), io::ErrorKind::PermissionDenied),
            }
            assert_eq!(cancel.is_cancelled(), matches!(stop, Stop::CancelAt(_)));
            let mut flow = vec![Event::Open, Event::ReadSource];
            if last >= 4 { flow.push(Event::Lookahead); }
            if stop == Stop::Recover { flow.push(Event::Stream); }
            assert_eq!(FLOW.take(), flow);
            assert_eq!(buf, match bytes { 0 => [0; 4], 3 => *b"nee\0", _ => *b"need" });
            assert_eq!(CLOCK_READS.get(), 2 * (last + 1) as u64);
            let mut costs = FindStages { visited: 1, bytes_read: bytes, ..Default::default() };
            let mut rows = Vec::new();
            for (i, &[op, request, returned, error]) in expected[..=last].iter().enumerate() {
                let i = i as i128;
                let outer = 501 * (2 * i + 1);
                let cost = Duration::from_nanos(outer as u64);
                let field = match op {
                    0 => &mut costs.open,
                    1 => &mut costs.initial_read,
                    _ => &mut costs.eof_check,
                };
                field.count += 1;
                field.total += cost;
                field.max = cost;
                field.first_max_visit = 1;
                costs.open_read += cost;
                let base = (i + 1) * 10000;
                let elapsed = if i == 1 { 0 } else { 30 + i };
                let delta = if i == 1 { 0 } else { 1000 };
                let gap = match i { 0 => 0, 2 => 100, _ => 71 - i };
                rows.push([1, 42, op, request, returned, error, elapsed,
                           base, 2 * base, 0, base + delta, 2 * base + 3 * delta, 0, outer, gap]);
            }
            assert_eq!(s, costs);
            let trace: String = EVENTS.take().into_iter().collect();
            let operations = &"orrreee"[..=last];
            let b = DATA.take();
            assert!(!b.overflow);
            if tid == 0 {
                assert!(b.rows.is_empty() && b.previous.is_none());
                assert_eq!(trace, operations);
            } else {
                assert_eq!(trace, operations.chars().map(|op| format!("cw{op}wc")).collect::<String>());
                assert_eq!(b.rows, rows);
            }
        }
    }

    #[test]
    fn isolated_visit_retry_costs() {
        exercise(Stop::Recover, false);
    }

    #[test]
    fn isolated_visit_retry_stop() {
        for i in [2, 3, 5, 6] { exercise(Stop::CancelAt(i), false); }
        exercise(Stop::CancelAt(6), true);
        for i in [3, 6] { exercise(Stop::FailAt(i), false); }
    }
}

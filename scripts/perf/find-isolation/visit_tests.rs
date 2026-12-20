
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

// Use the actual patched retry loop and its caller, with only the reader,
// collector and unrelated search events supplied by this offline harness.
mod retries {
    use super::*;
    use crate as storm_open_clock;
    const SMALL_FILE_BYTES: usize = 8192;
    enum Event { ReadSource, Lookahead }
    fn observe(_: Event) {}
    struct Collector<'a> { cancel: &'a cancel::Cancel, cancelled: bool }
    struct Attempts(usize);
    impl Read for Attempts {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            self.0 += 1;
            let initial = self.0 <= 3;
            assert_eq!(buf.len(), if initial { 4 } else { 1 });
            event(if initial { 'r' } else { 'e' });
            match self.0 {
                1 | 2 | 4 | 5 => Err(io::ErrorKind::Interrupted.into()),
                3 => b"nee".as_slice().read(buf),
                6 => b"d".as_slice().read(buf),
                _ => panic!("unexpected retry"),
            }
        }
    }

    include!("retry_probe.rs");

    #[test]
    fn isolated_visit_retry_costs() {
        let path = Path::new("Component42.tsx");
        for tid in [0, 1] {
            DATA.set(Buffer { tid, visit: 1, file: 42, ..Default::default() });
            CLOCK_READS.set(0);
            let mut s = FindStages { visited: 1, ..Default::default() };
            let mut probe = Probe { stages: Some(&mut s) };
            let mut sink = Collector { cancel: &cancel::Cancel::new(), cancelled: false };
            let mut buf = [0; 4];
            let n = probe.attempt(path, |p| {
                assert_eq!(path, p);
                event('o');
                Ok(Attempts(0))
            }, &mut buf, &mut sink).unwrap();
            assert_eq!((n, buf), (4, *b"need"));
            assert_eq!(s.bytes_read, 4);
            assert_eq!((s.open.count, s.initial_read.count, s.eof_check.count), (1, 3, 3));
            assert_eq!(s.open_read, s.open.total + s.initial_read.total + s.eof_check.total);
            let rows = DATA.take().rows;
            let events: String = EVENTS.take().into_iter().collect();
            if tid == 0 {
                assert!(rows.is_empty());
                assert_eq!(events, "orrreee");
                continue;
            }
            assert_eq!(events, "orrreee".chars().map(|op| format!("cw{op}wc")).collect::<String>());
            assert_eq!(rows.len(), 7);
            let mut totals = [0_u128; 3];
            for (i, expected) in [
                [0,0,0,0], [1,4,-1,-2], [1,4,-1,-2], [1,4,3,0],
                [2,1,-1,-2], [2,1,-1,-2], [2,1,1,0],
            ].iter().enumerate() {
                let row = rows[i];
                assert_eq!(&row[..2], &[1, 42]);
                assert_eq!(&row[2..6], expected);
                assert_eq!(row[13], 501 * (2 * i as i128 + 1));
                totals[row[2] as usize] += row[13] as u128;
            }
            assert_eq!(totals, [s.open.total, s.initial_read.total, s.eof_check.total].map(|d| d.as_nanos()));
        }
    }
}

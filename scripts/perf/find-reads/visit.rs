// The injector supplies the existing T128 platform clock and fixture ID functions.
use std::{cell::RefCell, io::{self, Read}, path::Path, time::{Duration, Instant}};

const LIMIT: usize = 3 * 2501;

#[derive(Default)]
struct Buffer {
    tid: u64,
    rows: Vec<[i128; 15]>,
    overflow: bool,
    hit: Option<(usize, usize)>,
    visit: usize,
    file: usize,
}

thread_local! {
    static DATA: RefCell<Buffer> = RefCell::default();
}

fn elapsed(start: Instant, stop: Instant) -> i128 {
    stop.checked_duration_since(start).map_or(-1, |d| d.as_nanos() as i128)
}

#[cfg(not(test))]
fn wall() -> Instant { Instant::now() }

fn record<T>(b: &mut Buffer, op: i128, request: usize, work: impl FnOnce() -> io::Result<T>,
             bytes: impl FnOnce(&T) -> usize) -> io::Result<T> {
    if b.tid == 0 { return work(); }
    if b.rows.len() == LIMIT {
        b.overflow = true;
        return work();
    }
    let [u0, s0, e0] = cpu(b.tid);
    let start = wall();
    let result = work();
    let stop = wall();
    let [u1, s1, e1] = cpu(b.tid);
    let (returned, error) = match &result {
        Ok(value) => (bytes(value) as i128, 0),
        Err(e) if e.kind() == io::ErrorKind::Interrupted => (-1, -2),
        Err(e) => (-1, e.raw_os_error().unwrap_or(-1)),
    };
    b.rows.push([b.visit as i128, b.file as i128, op, request as i128, returned,
                 error.into(), elapsed(start, stop), u0, s0, e0, u1, s1, e1, -1, -1]);
    result
}

pub fn observe<T>(path: &Path, work: impl FnOnce() -> io::Result<T>) -> io::Result<T> {
    DATA.with_borrow_mut(|b| {
        if b.tid != 0 {
            b.visit += 1;
            b.file = id(path);
        }
        record(b, 0, 0, work, |_| 0)
    })
}

pub fn read(op: i128, file: &mut impl Read, buf: &mut [u8]) -> io::Result<usize> {
    DATA.with_borrow_mut(|b| record(b, op, buf.len(), || file.read(buf), |n| *n))
}

// H supplies one enclosing duration on the last row of the visit.
// P and M supply one duration on each original operation.
pub fn outer(visit: usize, cost: Duration) {
    DATA.with_borrow_mut(|b| {
        if b.tid != 0 && !b.overflow {
            let r = b.rows.last_mut().unwrap();
            assert_eq!(r[0], visit as i128);
            let col = if cfg!(historic) { 14 } else { 13 };
            assert_eq!(r[col], -1);
            r[col] = cost.as_nanos() as i128;
        }
    })
}

#[cfg(test)]
thread_local! {
    static EVENTS: RefCell<Vec<char>> = RefCell::default();
    static EPOCH: Instant = Instant::now();
}

// Each enabled attempt must be CPU, wall, operation, wall, CPU.
#[cfg(test)]
fn event(kind: char) -> usize {
    EVENTS.with_borrow_mut(|events| {
        events.push(kind);
        events.len() - 1
    })
}

#[cfg(test)]
fn wall() -> Instant {
    let n = event('w');
    let i = (n / 5) as u64;
    let delta = if n % 5 == 3 && i != 1 { 30 + i } else { 0 };
    EPOCH.with(|start| *start + Duration::from_nanos(i * 100 + delta))
}

#[cfg(test)]
fn cpu(tid: u64) -> [i128; 3] {
    assert_eq!(tid, 1);
    let n = event('c');
    let i = (n / 5) as i128;
    let base = (i + 1) * 10_000;
    match (i, n % 5) {
        (1, _) | (_, 0) => [base, 2 * base, 0],
        (7, 4) => [0, 0, 9],
        (_, 4) => [base + 1000, 2 * base + 3000, 0],
        _ => panic!("misplaced CPU clock"),
    }
}
#[cfg(test)]
fn id(_: &Path) -> usize { 42 }

#[test]
fn read_visit_clocks() {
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
    for tid in [0, 1] {
        DATA.set(Buffer { tid, ..Default::default() });
        let path = Path::new("fixture");
        let mut f = observe(path, || { event('o'); Ok(Attempts(0)) }).unwrap();
        outer(1, Duration::from_secs(1));
        let mut buf = [0; 4];
        for _ in 0..2 {
            assert_eq!(read(1, &mut f, &mut buf).unwrap_err().kind(), io::ErrorKind::Interrupted);
        }
        assert_eq!(read(1, &mut f, &mut buf).unwrap(), 3);
        assert_eq!(read(2, &mut f, &mut buf[3..]).unwrap_err().kind(), io::ErrorKind::Interrupted);
        assert_eq!(read(2, &mut f, &mut buf[3..]).unwrap(), 1);
        assert_eq!(buf, *b"need");
        assert_eq!(read(2, &mut f, &mut buf[3..]).unwrap_err().kind(), io::ErrorKind::PermissionDenied);
        assert_eq!(f.0, 6);
        assert!(observe::<()>(path, || {
            event('o');
            Err(io::Error::from_raw_os_error(5))
        }).is_err());
        let b = DATA.take();
        let events: String = EVENTS.take().into_iter().collect();
        if tid == 0 {
            assert_eq!(events, "orrreeeo");
            assert!(b.rows.is_empty());
            continue;
        }
        assert_eq!(events, "orrreeeo".chars().map(|op| format!("cw{op}wc")).collect::<String>());
        assert_eq!(b.rows.len(), 8);
        for (i, r) in b.rows.iter().enumerate() {
            let base = (i as i128 + 1) * 10_000;
            assert_eq!(&r[7..10], &[base, 2 * base, 0]);
            match i {
                1 => assert_eq!(&r[6..13], &[0, 20000, 40000, 0, 20000, 40000, 0]),
                7 => assert_eq!(&r[10..13], &[0, 0, 9]),
                _ => assert_eq!(&r[10..13], &[base + 1000, 2 * base + 3000, 0]),
            }
            if i != 1 { assert_eq!(r[6], 30 + i as i128); }
        }
        assert_eq!(b.rows[0][13], 1_000_000_000);
        for (r, expected) in b.rows[1..7].iter().zip([
            [1,4,-1,-2], [1,4,-1,-2], [1,4,3,0], [2,1,-1,-2], [2,1,1,0], [2,1,-1,-1]
        ]) {
            assert_eq!(&r[..2], &[1,42]);
            assert_eq!(&r[2..6], &expected);
        }
        assert_eq!(&b.rows[7][..6], &[2,42,0,0,-1,5]);
    }
}

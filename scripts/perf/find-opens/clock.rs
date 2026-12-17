// Only in the disposable macOS builds. XNU bsd/sys/proc_info.h:766
// and osfmk/kern/bsd_kern.c:1135-1156. CPU values have microsecond
// granularity, expressed in ns. Preserve ties and failed reads.
use std::{cell::RefCell, io::{self, Write}, path::Path, time::Instant};

const LIMIT: usize = 2501;

#[derive(Default)]
struct Buffer {
    tid: u64,
    rows: Vec<[i128; 11]>,
    overflow: bool,
    hit: Option<(usize, usize)>,
}

thread_local! {
    static DATA: RefCell<Buffer> = RefCell::default();
}

pub fn prepare(on: bool) {
    let mut buffer = Buffer::default();
    if on {
        // SAFETY: pthread_self names the caller and tid is writable.
        let rc = unsafe { libc::pthread_threadid_np(libc::pthread_self(), &mut buffer.tid) };
        assert_eq!(rc, 0);
        assert_ne!(buffer.tid, 0);
        buffer.rows = Vec::with_capacity(LIMIT);
    }
    DATA.set(buffer);
}

fn cpu(tid: u64) -> [i128; 3] {
    let mut info = std::mem::MaybeUninit::<libc::proc_threadinfo>::zeroed();
    let size = std::mem::size_of::<libc::proc_threadinfo>() as i32;
    // SAFETY: flavor 15 takes this exact buffer and a 64-bit thread ID.
    // Do not inspect a short result. -1 denotes a short read without errno.
    unsafe {
        let n = libc::proc_pidinfo(libc::getpid(), 15, tid, info.as_mut_ptr().cast(), size);
        if n != size {
            let code = io::Error::last_os_error().raw_os_error().unwrap_or(-1);
            return [0, 0, if n <= 0 && code > 0 { code.into() } else { -1 }];
        }
        let info = info.assume_init();
        [info.pth_user_time.into(), info.pth_system_time.into(), 0]
    }
}

fn resolution() -> i128 {
    let mut ts = std::mem::MaybeUninit::<libc::timespec>::uninit();
    // SAFETY: valid output storage. Read only on success.
    unsafe {
        if libc::clock_getres(libc::CLOCK_UPTIME_RAW, ts.as_mut_ptr()) != 0 {
            return -1;
        }
        let ts = ts.assume_init();
        i128::from(ts.tv_sec) * 1_000_000_000 + i128::from(ts.tv_nsec)
    }
}

// Component numbers are unique across the pinned 50,000-file fixture.
pub fn id(path: &Path) -> usize {
    path.file_name().unwrap().to_str().unwrap().strip_prefix("Component").unwrap()
        .strip_suffix(".tsx").unwrap().parse().unwrap()
}

pub fn hit(path: &Path, count: usize) {
    DATA.with_borrow_mut(|b| assert!(b.hit.replace((id(path), count)).is_none()));
}

pub fn observe<T>(path: &Path, open: impl FnOnce() -> io::Result<T>) -> io::Result<T> {
    DATA.with_borrow_mut(|b| {
        if b.tid == 0 { return open(); }
        if b.rows.len() == LIMIT {
            b.overflow = true;
            return open();
        }
        let [u0, s0, e0] = cpu(b.tid);
        let start = Instant::now();
        let result = open();
        let stop = Instant::now();
        let [u1, s1, e1] = cpu(b.tid);
        let elapsed = stop.checked_duration_since(start).map_or(-1, |d| d.as_nanos() as i128);
        let error = result.as_ref().err().map_or(0, |e| e.raw_os_error().unwrap_or(-1));
        b.rows.push([b.rows.len() as i128 + 1, id(path) as i128, error.into(),
                     elapsed, u0, s0, e0, u1, s1, e1, -1]);
        result
    })
}

pub fn outer(visit: usize, duration: std::time::Duration) {
    DATA.with_borrow_mut(|b| {
        if b.tid != 0 && !b.overflow {
            let row = b.rows.last_mut().unwrap();
            // T113 counts metadata skips as visits. Preserve any gap for rejection.
            row[0] = visit as i128;
            assert_eq!(row[10], -1);
            row[10] = duration.as_nanos() as i128;
        }
    });
}


pub fn finish() {
    emit(io::stderr().lock()).unwrap();
}

fn emit(mut out: impl Write) -> io::Result<()> {
    let b = DATA.take();
    let (first, hits) = b.hit.unwrap_or((usize::MAX, 0));
    writeln!(out, "paired_clock pid={} tid={} resolution_ns={} cpu_quantum_ns=1000 first={first} hits={hits} overflow={}",
             std::process::id(), b.tid, resolution(), u8::from(b.overflow))?;
    writeln!(out, "paired_rows {:?}", b.rows)
}

#[test]
fn paired_open_records_overflow() {
    prepare(true);
    DATA.with_borrow_mut(|b| b.rows.resize(LIMIT - 1, [0; 11]));
    let mut calls = 0;
    let error = observe(Path::new("Component10250.tsx"), || {
        calls += 1;
        Err::<(), _>(io::Error::from_raw_os_error(libc::ENOENT))
    }).unwrap_err();
    assert_eq!(error.raw_os_error(), Some(libc::ENOENT));
    outer(LIMIT, std::time::Duration::from_nanos(739));
    assert_eq!(observe(Path::new("Component10251.tsx"), || {
        calls += 1;
        Ok(42)
    }).unwrap(), 42);
    outer(LIMIT + 1, std::time::Duration::from_nanos(999));
    assert_eq!(calls, 2);
    let mut bytes = Vec::new();
    emit(&mut bytes).unwrap();
    let log = String::from_utf8(bytes).unwrap();
    let (clock, rows) = log.split_once('\n').unwrap();
    assert!(clock.ends_with("overflow=1"));
    assert_eq!(rows.matches("], [").count(), LIMIT - 1);
    assert!(rows.contains(&format!("[2501, 10250, {}, ", libc::ENOENT)));
    assert!(rows.ends_with(", 739]]\n"));
}

#[test]
fn paired_open_records() {
    let mut calls = 0;
    for enabled in [false, true] {
        prepare(enabled);
        let error = observe(Path::new("Component17.tsx"), || {
            calls += 1;
            Err::<(), _>(io::Error::from_raw_os_error(libc::ENOENT))
        }).unwrap_err();
        assert_eq!(error.raw_os_error(), Some(libc::ENOENT));
        outer(1, std::time::Duration::from_nanos(739));
        let b = DATA.take();
        assert_eq!(b.rows.len(), usize::from(enabled));
        if enabled {
            assert_eq!(&b.rows[0][..3], &[1, 17, libc::ENOENT as i128]);
            assert_eq!(b.rows[0][10], 739);
        }
    }
    assert_eq!(calls, 2);
}

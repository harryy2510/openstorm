// Disposable macOS diagnostic crate. XNU bsd/sys/proc_info.h uses flavor
// 15 for a 64-bit thread ID. Only the two CPU times leave the buffer.
pub fn read() -> [u64; 3] {
    let mut tid = 0;
    let mut info = std::mem::MaybeUninit::<libc::proc_threadinfo>::zeroed();
    let size = std::mem::size_of::<libc::proc_threadinfo>() as i32;
    // SAFETY: the calling pthread is live, tid is writable, and the buffer
    // matches PROC_PIDTHREADID64INFO_SIZE. Require a complete result.
    unsafe {
        assert_eq!(libc::pthread_threadid_np(libc::pthread_self(), &mut tid), 0);
        assert!(tid > 0);
        assert_eq!(libc::proc_pidinfo(libc::getpid(), 15, tid, info.as_mut_ptr().cast(), size), size);
        let info = info.assume_init();
        [tid, info.pth_user_time, info.pth_system_time]
    }
}

use std::cell::RefCell;
use std::time::{Duration, Instant};

type Sample = [u64; 9];
thread_local! {
    static DATA: RefCell<(bool, Vec<Sample>)> = const { RefCell::new((false, Vec::new())) };
}

pub fn prepare(enabled: bool) {
    DATA.with_borrow_mut(|state| *state = (enabled, Vec::with_capacity(2501)));
}

// Outer CPU brackets include the timer and bookkeeping. Pair them with
// empty brackets under the same clocks, never subtract them as a correction.
fn bracket<T>(f: impl FnOnce() -> (T, Duration)) -> (T, [u64; 5]) {
    let [tid, u0, s0] = read();
    let start = Instant::now();
    let (result, elapsed) = f();
    let outer = start.elapsed();
    let [end_tid, u1, s1] = read();
    assert_eq!(tid, end_tid);
    (result, [tid, elapsed.as_nanos() as u64, outer.as_nanos() as u64,
              u1.checked_sub(u0).unwrap(), s1.checked_sub(s0).unwrap()])
}

fn blank() -> [u64; 5] {
    bracket(|| {
        let start = Instant::now();
        (std::hint::black_box(()), start.elapsed())
    }).1
}

pub fn observe<T>(open: impl FnOnce() -> (T, Duration)) -> T {
    DATA.with_borrow_mut(|(enabled, rows)| {
        assert!(rows.len() < 2501);
        if !*enabled {
            let (file, elapsed) = open();
            rows.push([0, elapsed.as_nanos() as u64, 0, 0, 0, 0, 0, 0, 0]);
            return file;
        }
        let (file, actual, empty) = if rows.len() % 2 == 0 {
            let empty = blank();
            let (file, actual) = bracket(open);
            (file, actual, empty)
        } else {
            let (file, actual) = bracket(open);
            (file, actual, blank())
        };
        assert_eq!(actual[0], empty[0]);
        rows.push([actual[0], actual[1], actual[2], actual[3], actual[4],
                   empty[1], empty[2], empty[3], empty[4]]);
        file
    })
}

pub fn take() -> Vec<Sample> {
    DATA.with_borrow_mut(|state| std::mem::take(&mut state.1))
}

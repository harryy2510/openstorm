use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

type Sample = [u64; 14];
thread_local! {
    static DATA: RefCell<(usize, PathBuf, Vec<Sample>)> =
        RefCell::new((6, PathBuf::new(), Vec::new()));
}

pub fn prepare(k: usize, stable: PathBuf) {
    DATA.with_borrow_mut(|state| *state = (k, stable, Vec::with_capacity(2501)));
}

pub fn enabled() -> bool {
    DATA.with_borrow(|state| state.0 != 6)
}

// Inner elapsed, outer elapsed, user and system ns. Outer CPU includes
// timer and observer work. Never interpret elapsed minus CPU as wait.
fn bracket<T>(f: impl FnOnce() -> (T, Duration)) -> (T, u64, [u64; 4]) {
    let [tid, u0, s0] = read();
    let start = Instant::now();
    let (result, elapsed) = f();
    let outer = start.elapsed();
    let [end_tid, u1, s1] = read();
    assert_eq!(tid, end_tid);
    (result, tid, [elapsed.as_nanos() as u64, outer.as_nanos() as u64,
                   u1.checked_sub(u0).unwrap(), s1.checked_sub(s0).unwrap()])
}

fn control(path: &Path) -> (std::fs::File, Duration) {
    let start = Instant::now();
    let file = std::fs::File::open(path);
    let elapsed = start.elapsed();
    (file.unwrap(), elapsed)
}

pub fn observe<T>(open: impl FnOnce() -> (T, Duration)) -> T {
    DATA.with_borrow_mut(|(shift, stable, rows)| {
        assert!(rows.len() < 2501);
        let permutations = [[0,1,2], [0,2,1], [1,0,2], [1,2,0], [2,0,1], [2,1,0]];
        let index = (rows.len() + *shift) % 6;
        let mut op = Some(open);
        let mut actual = None;
        let mut row = [0; 14];
        row[13] = index as u64;
        for kind in permutations[index] {
            let (tid, times) = if kind == 0 {
                let (file, tid, times) = bracket(op.take().unwrap());
                actual = Some(file);
                (tid, times)
            } else {
                let path = if kind == 1 { stable.as_path() } else { Path::new("/dev/null") };
                let (file, tid, times) = bracket(|| control(path));
                drop(file);
                (tid, times)
            };
            assert!(row[0] == 0 || row[0] == tid);
            row[0] = tid;
            row[1+kind*4..5+kind*4].copy_from_slice(&times);
        }
        rows.push(row);
        actual.unwrap()
    })
}

pub fn take() -> Vec<Sample> {
    DATA.with_borrow_mut(|state| std::mem::take(&mut state.2))
}

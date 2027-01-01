
// Appended to the shared T137 record/read helpers. Operation 3 is metadata.
use std::io::Write;

pub fn open<T>(path: &Path, work: impl FnOnce() -> io::Result<T>) -> io::Result<T> {
    DATA.with_borrow_mut(|b| {
        if b.tid != 0 {
            assert_eq!(b.file, id(path));
        }
        record(b, 0, 0, work, |_| 0)
    })
}

thread_local! {
    static TAIL: std::cell::Cell<Option<Duration>> = const { std::cell::Cell::new(None) };
}

pub fn returned(tail: Duration) {
    assert!(TAIL.replace(Some(tail)).is_none());
}

pub fn finish(
    dest: &Path,
    ticket: u64,
    enabled: bool,
    ids: &[usize],
    summary: [u128; 9],
    logs: &[String],
) -> io::Result<()> {
    let b = DATA.take();
    let (first, hits) = b.hit.unwrap();
    let [cancelled, truncated, results, hit, metadata, opening, initial, eof, aggregate] = summary;
    let tail = TAIL.take().unwrap().as_nanos();
    let header = [
        ticket as i128, enabled as i128, std::process::id() as i128, b.tid as i128,
        resolution(), 1000, b.overflow as i128, first as i128, hits as i128,
        cancelled as i128, truncated as i128, results as i128, hit as i128, tail as i128,
        metadata as i128, opening as i128, initial as i128, eof as i128, aggregate as i128,
    ];
    // Only numeric fields and the three original, path-free log lines.
    assert_eq!(ids.len(), 2501);
    assert_eq!(logs.len(), 3);
    let mut bytes = Vec::new();
    writeln!(bytes, "{header:?}\n{ids:?}\n{:?}", b.rows)?;
    for line in logs {
        writeln!(bytes, "{line}")?;
    }
    if bytes.len() > 4 << 20 {
        return Err(io::Error::other("oversized Find sidecar"));
    }
    std::fs::File::create_new(dest)?.write_all(&bytes)
}

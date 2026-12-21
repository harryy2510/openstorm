// Included in the disposable GPUI native module. The editor owns the recorder.
// Only platform layout misses and atlas callbacks cross the crate boundary.
type PhaseSink = fn(bool, bool);
thread_local! {
    static SINK: Cell<Option<PhaseSink>> = const { Cell::new(None) };
    static PAINT: RefCell<[u64; 2]> = const { RefCell::new([0; 2]) };
}

pub fn begin_live(clock: Clock, sink: PhaseSink) {
    begin(clock);
    assert!(SINK.replace(Some(sink)).is_none());
}

pub fn finish_live() -> (Counts, Details, [u64; 2]) {
    let counts = finish();
    SINK.take().unwrap();
    (counts, details(), PAINT.take())
}

fn boundary(kind: usize, enter: bool) {
    if matches!(kind, 1 | 6) && let Some(sink) = SINK.get() {
        sink(enter, kind == 6);
    }
}

pub fn submission(value: impl std::hash::Hash) {
    use std::hash::{Hash, Hasher};
    if let Some(i) = LANE.get() {
        PAINT.with_borrow_mut(|v| {
            let mut h = std::hash::DefaultHasher::new();
            (v[i], value).hash(&mut h);
            v[i] = h.finish();
        });
    }
}

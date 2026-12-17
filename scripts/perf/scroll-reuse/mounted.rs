// Keep lightweight mounted observations independent of the traced probe.
thread_local! {
    static ACTUAL: RefCell<Vec<[f32; 7]>> = const { RefCell::new(Vec::new()) };
    static SELECTION: std::cell::Cell<[usize; 2]> = const { std::cell::Cell::new([0; 2]) };
}

pub fn mounted(value: [f32; 7]) {
    ACTUAL.with_borrow_mut(|v| {
        assert!(v.len() < 128);
        v.push(value);
    });
}

pub fn samples() -> Vec<[f32; 7]> {
    ACTUAL.take()
}

pub fn select(old: &Range<usize>, new: &Range<usize>) -> bool {
    static REUSE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    let reuse = *REUSE.get_or_init(|| match std::env::var("REUSE_PATH").unwrap().as_str() {
        "R" => true,
        "U" => false,
        _ => panic!("unknown viewport path"),
    });
    let mut counts = SELECTION.get();
    counts[usize::from(reuse)] += old.end.min(new.end).saturating_sub(old.start.max(new.start));
    SELECTION.set(counts);
    reuse
}

pub fn selection() -> [usize; 2] {
    SELECTION.get()
}

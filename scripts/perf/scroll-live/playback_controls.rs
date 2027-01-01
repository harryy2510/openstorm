// Actions only. Same loader, output constructor, cursor, journal and hooks.
#![allow(dead_code)]
mod theme;
use theme::TokenKind;
mod recorder;
mod tape;
mod live;
mod highlight {
    use crate::TokenKind;
    use std::{ops::Range, sync::Arc};
    pub struct HighlightSpan { pub range: Range<usize>, pub kind: TokenKind }
    pub enum Windows { One(Range<usize>) }
    pub enum SyntaxError { Cancelled }
    pub struct JobOutput {
        tree: Option<()>, pub version: u64, pub window: Windows,
        pub result: Result<Vec<HighlightSpan>, SyntaxError>,
    }
    include!("playback_output.rs");
}
use live::*;
use std::sync::{Arc, atomic::AtomicBool};
use std::time::Instant;

fn flag() -> Arc<AtomicBool> { Arc::new(AtomicBool::new(false)) }

fn submit(version: u64, window: std::ops::Range<usize>, flag: Arc<AtomicBool>) {
    let ticket = Some(request(version, window, flag));
    SUPPRESS
    panic!("worker launched");
}

fn deliver(version: u64, child: Option<Arc<AtomicBool>>) {
    let output = playback::next().expect("missing delivery");
    let highlight::Windows::One(window) = output.window;
    receive(output.version, &window);
    let changed = output.result.is_ok() && output.version == version;
    if let Ok(spans) = output.result {
        assert_eq!(spans.iter().map(|s| (s.range.clone(), s.kind as usize)).collect::<Vec<_>>(),
                   [(2..4, 3), (6..8, 1)]);
    }
    resync(version, changed, || {
        let _sync = sync();
        if let Some(flag) = child { submit(version, 0..50, flag); }
    });
    invalidated(changed);
}

fn main() {
    let args: Vec<_> = std::env::args().collect();
    let on = args[1] == "on";
    let fault = args[2].as_str();
    playback::preload(on);
    install(on, on.then(Instant::now),
        if on { || Some(Instant::now()) } else { || panic!("wall off") },
        if on { || Some(0) } else { || panic!("cpu off") });
    submit(0, 0..50, flag());
    deliver(0, None);
    if fault == "duplicate" { receive(0, &(0..50)); }
    let source = prepare().unwrap();
    prepared();
    paint();
    consumed(source, 71, 0, 91);
    initial();
    let fourth = flag();
    let mut samples = Vec::new();
    for step in 1usize..=1001 {
        let start = Instant::now();
        dispatch(start);
        if step == 7 { miss(); continue; }
        prepaint();
        {
            let _guard = sync();
            if step == 500 { submit(0, 0..if fault == "request" { 49 } else { 50 }, flag()); }
            if step == 1001 {
                if fault == "unconsumed" { freeze(); }
                submit(2, 0..50, flag());
            }
        }
        let stale = || {
            cancel(&fourth);
            if fault == "shift" { prepare(); }
            deliver(2, Some(flag()));
        };
        let early = args[3] == "early";
        if step == 502 && early { stale(); }
        if step == 1000 && fault == "cross" { deliver(2, None); }
        let source = prepare().unwrap();
        prepared();
        if step == 502 && !early { stale(); }
        if step == 8 { miss(); continue; }
        if step == 1000 && fault != "omit" { deliver(2, None); }
        paint();
        let overlap = (step * 10 + 26).min(10001) - (step * 10).min(10000);
        consumed(source, 71, overlap, 91);
        if step == 1001 { painted(None); break; }
        let stop = Instant::now();
        painted(Some(stop));
        samples.push((stop - start).as_micros());
        if step == 501 {
            let third = flag();
            deliver(0, Some(third.clone()));
            cancel(&third);
            deliver(1, Some(fourth.clone()));
        }
    }
    if fault == "extra" { dispatch(Instant::now()); }
    let frozen = freeze();
    std::thread::spawn(move || {
        let count = frozen.emit(std::io::stdout().lock()).unwrap();
        println!("[{count},{samples:?}]");
    }).join().unwrap();
}

// Exercise the same enum order as the disposable editor.
#[allow(dead_code)]
#[path = "../../../crates/storm-syntax/src/theme.rs"]
mod theme;
use theme::TokenKind;
mod tape;
use tape::{Event::*, Request as Job, Runs};
use std::io::{self, Read, Write};

fn main() {
    let args: Vec<_> = std::env::args_os().collect();
    if args.len() == 1 {
        // An endless reader must stop at the very first excess byte.
        let mut left = io::repeat(0).take(tape::LIMIT as u64 + 2);
        assert!(tape::load(io::empty(), &mut left, b"x", 1, |_, _| ()).is_none());
        assert_eq!(left.limit(), 1);
        return;
    }
    let file = std::fs::File::open(&args[1]).unwrap();
    let summary = args.len() > 4;
    let mut built = 0;
    let input = tape::load(file, io::stdin().lock(), args[2].as_encoded_bytes(),
        args[3].to_str().unwrap().parse().unwrap(), |request, spans| {
            built += 1;
            (request.clone(), spans)
        });
    let Some(mut queue) = input else { std::process::exit(2) };
    // Both streams are gone. Mismatches must not consume input.
    let first = queue.peek().unwrap().0;
    let wrong = tape::Position { index: first.index + 1, ..first };
    assert!(queue.consume(wrong, |_| true).is_none());
    assert!(queue.consume(first, |e| matches!(e, Paint)).is_none());
    let mut out = io::BufWriter::new(io::stdout().lock());
    let mut seen = 0;
    let mut count = 0;
    let mut total = 0;
    while let Some(&(pos, _)) = queue.peek() {
        assert_eq!(pos.index, count);
        count += 1;
        let event = queue.consume(pos, |_| true).unwrap();
        let (kind, args) = match event {
            Request(Job { id, revision, window, parent }) =>
                ("request", format!("[{id},{revision},{},{},{parent}]", window.start, window.end)),
            Receive(id, (job, spans)) => {
                seen += 1;
                assert_eq!(id, job.id);
                total += spans.as_ref().map_or(0, Runs::len);
                if args.len() > 4 { continue; }
                let revision = job.revision;
                let data = if let Some(spans) = spans {
                    let runs: Vec<_> = spans.into_iter().map(|(r, k)|
                        [r.start, r.end, k as usize]).collect();
                    format!(r#"[{id},{revision},"ok",{runs:?}]"#)
                } else {
                    format!(r#"[{id},{revision},"stopped",null]"#)
                };
                ("receive", data)
            }
            Cancel(id) => ("cancel", format!("[{id}]")),
            Decision(id, rev, state, child) =>
                ("decision", format!(r#"[{id},{rev},"{state}",{child}]"#)),
            Invalidate(id, changed) => ("invalidate", format!("[{id},{}]", u8::from(changed))),
            Initial(view) => ("initial", format!("{view:?}")),
            Dispatch => ("dispatch", "[]".into()),
            Prepaint => ("prepaint", "[]".into()),
            Enter(phase) => ("enter", format!(r#"["{phase}"]"#)),
            Leave(phase) => ("leave", format!(r#"["{phase}"]"#)),
            Paint => ("paint", "[]".into()),
            Painted(view) => ("painted", format!("{view:?}")),
            Miss => ("miss", "[]".into()),
            Clamp(id) => ("clamp", format!("[{id}]")),
        };
        if !summary {
            writeln!(out, r#"[{},"{}","{kind}",{args}]"#, pos.step, pos.stage).unwrap();
        }
    }
    assert!(queue.exhausted() && seen == built);
    if args.len() > 4 { writeln!(out, "[{count},{seen},{total}]").unwrap(); }
}

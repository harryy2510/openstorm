use super::*;
use Event::{Clamp, Dispatch, Enter, Leave, Miss, Paint};
use Outcome::*;
use ResultKind::*;

fn windows<const N: usize>(ranges: [Range<usize>; N]) -> Windows {
    Windows::capture(ranges)
}

fn job(id: usize, window: Range<usize>) -> Request {
    Request { id, revision: 3, windows: windows([window]) }
}

fn input(visible: Windows) -> Input {
    Input {
        revision: 3, size: 1000, current: true, full: false,
        visible, previous: windows([0..100]), result: Success,
    }
}

fn deliver(j: Request, i: Input, actual: Outcome, child: Option<Request>) -> Event {
    let _done = Completion;
    before(j.revision, j.windows, i);
    outcome(actual);
    let invalidated = matches!(actual, Accepted | Disabled);
    if invalidated { notify(); }
    if let Some(next) = child { request(next.revision, next.windows); }
    Event::Delivery {
        id: j.id, input: i, invalidated, follow: child,
    }
}

#[test]
fn partial_delivery_records() {
    for source in [Source::S, Source::P, Source::M] {
        let binding = Binding { launch: 7, source };
        let partial = input(windows([90..110]));
        let far = input(windows([20..30, 800..820]));
        let mut stale = partial;
        stale.current = false;
        stale.revision = 4;
        let mut cancelled = stale;
        cancelled.result = Cancelled;
        let mut evicted = partial;
        evicted.full = true;
        evicted.current = false;
        evicted.previous = windows([0..0]);
        let mut error = partial;
        error.result = Error;
        let mut shifted = partial;
        shifted.current = false;
        // The labels below are fixed independently of the observer.
        let (actual, reason) = match source {
            Source::S | Source::P => (Accepted, Reason::Replace),
            Source::M => (Retained, Reason::Partial),
        };
        for (i, incoming, observed, expected, child) in [
            (input(windows([5..30])), 10..50, Retained, Reason::Complete, false),
            (partial, 700..800, actual, reason, true),
            (partial, 110..170, actual, reason, true),
            (partial, 109..170, Accepted, Reason::Replace, true),
            (far, 790..900, Accepted, Reason::Replace, true),
            (far, 150..700, actual, reason, true),
            (input(windows([100..105])), 600..700, Accepted, Reason::Replace, true),
            (input(windows([])), 600..700, Accepted, Reason::Replace, false),
            (shifted, 600..700, Accepted, Reason::Replace, true),
            (stale, 600..700, Stale, Reason::Stale, true),
            (cancelled, 600..700, Stale, Reason::Cancelled, true),
            (evicted, 600..700, Stale, Reason::Evicted, true),
            (error, 600..700, Disabled, Reason::Error, false),
        ] {
            start(binding);
            let j = job(1, incoming);
            request(j.revision, j.windows);
            let follow = child.then_some(Request {
                id: 2, revision: i.revision, windows: windows([0..920]),
            });
            deliver(j, i, observed, follow);
            let tape = take().unwrap();
            let row = &tape.records[0];
            assert_eq!(row.input, i);
            assert_eq!(row.job, j);
            assert_eq!(row.binding, binding);
            assert_eq!(row.classify(), Some(expected));
            let mut bad = row.clone();
            bad.actual = Some(if observed == Accepted { Retained } else { Accepted });
            assert_eq!(bad.classify(), None);
            bad = row.clone();
            bad.invalidated = !bad.invalidated;
            assert_eq!(bad.classify(), None);
            bad = row.clone();
            bad.follow = if child { None } else { Some(job(2, 0..920)) };
            assert_eq!(bad.classify(), None);
        }
    }
}

fn mark(events: &mut Vec<Event>, boundaries: impl IntoIterator<Item = Event>) {
    for e in boundaries {
        boundary(match &e {
            Dispatch(_) => Boundary::Dispatch,
            Enter => Boundary::Enter,
            Leave => Boundary::Leave,
            Paint(_) => Boundary::Paint,
            Miss => Boundary::Miss,
            Clamp => Boundary::Clamp,
            _ => panic!("expected a frame boundary"),
        });
        events.push(e);
    }
}

// Untimed control. Hold B through the return, then hold the follow-up
// through preparation. Only the clamp may paint the third job.
fn reverse(source: Source) -> (Binding, Tape, Vec<Event>) {
    reverse_with(source, Trip::Painted)
}

enum Trip { Painted, MissAfterChild, PrepareFirst, PrepareSecond }

fn reverse_with(source: Source, trip: Trip) -> (Binding, Tape, Vec<Event>) {
    let binding = Binding { launch: 19, source };
    start(binding);
    let a = job(1, 0..100);
    let b = job(2, 600..700);
    let c = job(3, 70..150);
    let mut events = Vec::new();
    let mut initial = input(windows([10..30]));
    initial.current = false;
    initial.previous = windows([0..0]);
    request(3, a.windows);
    events.push(Event::Request(a));
    events.push(deliver(a, initial, Accepted, None));
    mark(&mut events, [Dispatch(0), Enter, Leave, Paint(Some(1)), Dispatch(1)]);
    request(3, b.windows);
    events.push(Event::Request(b));
    let (observed, previous) = match source {
        Source::M => (Retained, a),
        Source::S | Source::P => (Accepted, b),
    };
    let mut returned = input(windows([90..110]));
    // Either movement can miss without preparation. In both schedules
    // B lands at tick 9 and C remains outstanding through the clamp.
    if matches!(trip, Trip::PrepareFirst | Trip::PrepareSecond) {
        if matches!(trip, Trip::PrepareFirst) {
            mark(&mut events, [Enter, Leave, Miss, Dispatch(2)]);
        } else {
            mark(&mut events, [Miss, Dispatch(2), Enter, Leave]);
        }
        events.push(deliver(b, returned, observed, Some(c)));
        mark(&mut events, [Miss, Dispatch(3), Enter, Leave, Paint(Some(previous.id)), Clamp]);
        return (binding, take().unwrap(), events);
    }
    mark(&mut events, [Enter, Leave, Paint(Some(1)), Dispatch(2)]);
    events.push(deliver(b, returned, observed, Some(c)));
    mark(&mut events, [Enter, Leave]);
    returned.previous = previous.windows;
    events.push(deliver(c, returned, Accepted, None));
    let end = if matches!(trip, Trip::MissAfterChild) { Miss } else { Paint(Some(previous.id)) };
    mark(&mut events, [end, Dispatch(3), Enter, Leave, Paint(Some(3)), Clamp]);
    (binding, take().unwrap(), events)
}

fn check_outstanding(binding: Binding) {
    start(binding);
    let mut events = Vec::new();
    mark(&mut events, [Dispatch(0), Enter, Leave, Paint(None), Dispatch(1)]);
    let pending = job(1, 0..100);
    request(pending.revision, pending.windows);
    events.push(Event::Request(pending));
    mark(&mut events, [Enter, Leave, Paint(None), Dispatch(2), Enter, Leave, Paint(None), Clamp]);
    let tape = take().unwrap();
    assert_eq!(tape.decode(binding, 1, &events), Some(vec![]));
    events.swap(4, 5);
    assert!(tape.decode(binding, 1, &events).is_none());
}

fn check_disabled(binding: Binding) {
    for restart in [false, true] {
        start(binding);
        let mut events = Vec::new();
        let mut i = input(windows([10..30]));
        i.current = false;
        i.previous = windows([0..0]);
        i.result = Error;
        let first = job(1, 0..100);
        request(first.revision, first.windows);
        events.push(Event::Request(first));
        events.push(deliver(first, i, Disabled, None));
        let paint = if restart {
            let second = job(2, 0..100);
            request(second.revision, second.windows);
            events.push(Event::Request(second));
            i.result = Success;
            events.push(deliver(second, i, Accepted, None));
            Some(2)
        } else {
            None
        };
        mark(&mut events, [Dispatch(0), Enter, Leave, Paint(paint),
                           Dispatch(1), Enter, Leave, Paint(paint), Clamp]);
        let tape = take().unwrap();
        let expected = if restart { None } else { Some(vec![Reason::Error]) };
        assert_eq!(tape.decode(binding, 0, &events), expected);
    }
}

#[test]
fn partial_delivery_order() {
    for source in [Source::S, Source::P, Source::M] {
        let (binding, tape, events) = reverse(source);
        check_outstanding(binding);
        check_disabled(binding);
        let middle = match source {
            Source::M => Reason::Partial,
            Source::S | Source::P => Reason::Replace,
        };
        assert_eq!(tape.decode(binding, 2, &events),
                   Some(vec![Reason::Replace, middle, Reason::Replace]));
        assert!(tape.decode(Binding { launch: 20, source }, 2, &events).is_none());
        for k in 0..events.len() {
            let mut bad = events.clone();
            bad.remove(k);
            assert!(tape.decode(binding, 2, &bad).is_none());
            let mut bad = events.clone();
            bad.insert(k, events[k].clone());
            assert!(tape.decode(binding, 2, &bad).is_none());
        }
        let mut bad = events.clone();
        let dispatch = bad.iter().position(|e| matches!(e, Dispatch(1))).unwrap();
        bad.swap(dispatch, dispatch + 1);
        assert!(tape.decode(binding, 2, &bad).is_none());
        let receipt = events.iter().position(|e| matches!(e, Event::Delivery { id: 3, .. })).unwrap();
        let mut bad = events.clone();
        bad[receipt + 1] = Paint(Some(3));
        assert!(tape.decode(binding, 2, &bad).is_none());
        let (_, missed, journal) = reverse_with(source, Trip::MissAfterChild);
        assert!(missed.decode(binding, 2, &journal).is_some());
        assert!(tape.decode(binding, 2, &journal).is_none());
        assert!(missed.decode(binding, 2, &events).is_none());

        let (_, first, early) = reverse_with(source, Trip::PrepareFirst);
        let (_, second, late) = reverse_with(source, Trip::PrepareSecond);
        let expected = Some(vec![Reason::Replace, middle]);
        assert_eq!(first.records[1].boundary, 9);
        assert_eq!(second.records[1].boundary, 9);
        assert_eq!(first.decode(binding, 2, &early), expected);
        assert_eq!(second.decode(binding, 2, &late), expected);
        assert!(first.decode(binding, 2, &late).is_none());
        assert!(second.decode(binding, 2, &early).is_none());

        let mut bad = events.clone();
        bad.swap(receipt, receipt - 1);
        assert!(tape.decode(binding, 2, &bad).is_none());
        let mut bad = events.clone();
        bad.swap(receipt, receipt + 1);
        assert!(tape.decode(binding, 2, &bad).is_none());
        // A delivery between movements is distinct from the same
        // delivery immediately after dispatch, even with identical bytes.
        let mut gap = events.clone();
        let k = gap.iter().position(|e| matches!(e, Event::Dispatch(2))).unwrap();
        gap.swap(k, k + 1);
        assert!(tape.decode(binding, 2, &gap).is_none());
        let (_, mut shifted, _) = reverse(source);
        shifted.records[1].boundary -= 1;
        assert!(shifted.decode(binding, 2, &gap).is_some());
        for change in 0..11 {
            let (_, mut bad, _) = reverse(source);
            match change {
                0 => { bad.records.remove(2); }
                1 => bad.records.push(bad.records[1].clone()),
                2 => bad.records.swap(1, 2),
                3 => bad.records[1].binding.launch += 1,
                4 => bad.records[1].job.revision += 1,
                5 => bad.records[1].job.id += 1,
                6 => bad.records[1].input.previous = windows([0..99]),
                7 => bad.records[1].input.visible = Windows::capture((0..41).map(|p| p..p+1)),
                8 => bad.records[1].job.windows = windows([610..700]),
                9 => bad.records[1].input.visible = windows([90..111]),
                _ => bad.records[1].input.visible = windows([90..110, 0..10]),
            }
            assert!(bad.decode(binding, 2, &events).is_none());
        }
        start(binding);
        for _ in 0..8193 { boundary(Boundary::Enter); }
        assert!(take().unwrap().overflow);
        start(binding);
        request(3, windows([0..10]));
        before(3, windows([1..10]), input(windows([])));
        assert!(take().unwrap().overflow);
    }
}

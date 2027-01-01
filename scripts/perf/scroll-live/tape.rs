//! Before GPUI, compare the playback stream with the driver's retained capture.
//! The driver supplies identity and original bytes independently of the input file.
use std::io::Read;
use std::ops::Range;
use std::iter::Peekable;
use std::vec::IntoIter;
use super::TokenKind;

const EVENTS: usize = 500_000;
const JOBS: usize = 2_004;
const RUNS: usize = 1_000_000;
// Fixed envelope, largest event (paint) and nine bytes per ordered run.
pub const LIMIT: usize = 14 + 2048 + EVENTS * 52 + RUNS * 9;

#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub struct Position {
    pub index: usize,
    pub step: u16,
    pub stage: &'static str,
}

#[derive(Debug, PartialEq, Eq, Clone)]
pub struct Request {
    pub id: u64,
    pub revision: u64,
    pub window: Range<usize>,
    pub parent: u64,
}

pub type Runs = Vec<(Range<usize>, TokenKind)>;

#[derive(Debug, PartialEq, Eq)]
pub enum Event<T> {
    Request(Request),
    Cancel(u64),
    Receive(u64, T),
    Decision(u64, u64, &'static str, bool),
    Invalidate(u64, bool),
    Initial([u64; 6]),
    Dispatch,
    Prepaint,
    Enter(&'static str),
    Leave(&'static str),
    Paint,
    Painted([u64; 6]),
    Miss,
    Clamp(u64),
}

pub struct Tape<T>(Peekable<IntoIter<(Position, Event<T>)>>);

impl<T> Tape<T> {
    pub fn peek(&mut self) -> Option<&(Position, Event<T>)> { self.0.peek() }

    // Consume in sequence, moving prebuilt results without copying their runs.
    pub fn consume(&mut self, at: Position, matches: impl FnOnce(&Event<T>) -> bool)
        -> Option<Event<T>>
    {
        let (pos, event) = self.peek()?;
        if *pos != at || !matches(event) { return None; }
        self.0.next().map(|(_, event)| event)
    }

    pub fn exhausted(&mut self) -> bool { self.peek().is_none() }
}

struct Input<'a>(&'a [u8]);

impl Input<'_> {
    fn bytes<const N: usize>(&mut self) -> Option<[u8; N]> {
        let (head, rest) = self.0.split_at_checked(N)?;
        self.0 = rest;
        head.try_into().ok()
    }

    fn byte(&mut self) -> Option<u8> { Some(self.bytes::<1>()?[0]) }
    fn flag(&mut self) -> Option<bool> {
        match self.byte()? { 0 => Some(false), 1 => Some(true), _ => None }
    }
    fn word(&mut self) -> Option<u64> { Some(u64::from_le_bytes(self.bytes()?)) }
    fn count(&mut self) -> Option<usize> { Some(u32::from_le_bytes(self.bytes()?) as usize) }
    fn label(&mut self, labels: &[&'static str]) -> Option<&'static str> {
        labels.get(self.byte()? as usize).copied()
    }
    fn view(&mut self) -> Option<[u64; 6]> {
        let mut v = [0; 6];
        for field in &mut v { *field = self.word()?; }
        Some(v)
    }
}

fn bounded(source: impl Read, max: usize) -> Option<Vec<u8>> {
    let mut bytes = Vec::new();
    source.take(max as u64 + 1).read_to_end(&mut bytes).ok()?;
    (bytes.len() <= max).then_some(bytes)
}

// original is a separate stream from the trusted launcher (for example stdin).
// It must never be another handle to the candidate file. make prepares the
// editor's JobOutput, including the distinction between stopped and Ok([]).
pub fn load<T>(
    source: impl Read, original: impl Read, identity: &[u8], size: usize,
    mut make: impl FnMut(&Request, Option<Runs>) -> T,
) -> Option<Tape<T>> {
    if !(1..=8 << 20).contains(&size) || !(1..=2048).contains(&identity.len()) {
        return None;
    }
    let bytes = bounded(original, LIMIT)?;
    if bounded(source, bytes.len())? != bytes { return None; }
    let mut input = Input(&bytes);
    if input.bytes::<4>()? != *b"OST1" || u16::from_le_bytes(input.bytes()?) as usize != identity.len() {
        return None;
    }
    input.0 = input.0.strip_prefix(identity)?;
    if input.count()? != size { return None; }
    let n = input.count()?;
    if !(1..=EVENTS).contains(&n) || n > input.0.len() / 4 { return None; }
    let mut events = Vec::new();
    let mut current: Option<Request> = None;
    let (mut jobs, mut runs) = (0, 0usize);
    let mut cancelled = false;
    for index in 0..n {
        let step = u16::from_le_bytes(input.bytes()?);
        let stage = input.label(&["initial", "gap", "dispatch", "prepaint", "paint"])?;
        if step > 1001 { return None; }
        let at = Position { index, step, stage };
        let event = match input.byte()? {
            0 => {
                jobs += 1;
                let id = input.word()?;
                let revision = input.word()?;
                let start = usize::try_from(input.word()?).ok()?;
                let end = usize::try_from(input.word()?).ok()?;
                let parent = input.word()?;
                if current.is_some() || jobs > JOBS || id != jobs as u64 || parent >= id
                    || start >= end || end > size || end - start > 256 << 10
                { return None; }
                let request = Request { id, revision, window: start..end, parent };
                current = Some(request.clone());
                cancelled = false;
                Event::Request(request)
            }
            1 => {
                let id = input.word()?;
                if current.as_ref()?.id != id || cancelled { return None; }
                cancelled = true;
                Event::Cancel(id)
            }
            2 => {
                let request = current.take()?;
                if input.word()? != request.id || input.word()? != request.revision { return None; }
                let ok = input.flag()?;
                let count = input.count()?;
                runs = runs.checked_add(count)?;
                if runs > RUNS || count > input.0.len() / 9 || (!ok && (!cancelled || count != 0)) {
                    return None;
                }
                let mut spans = Vec::with_capacity(count);
                let mut cursor = request.window.start;
                for _ in 0..count {
                    let a = input.count()?;
                    let b = input.count()?;
                    let kind = *TokenKind::ALL.get(input.byte()? as usize)?;
                    if a < cursor || a >= b || b > request.window.end { return None; }
                    spans.push((a..b, kind));
                    cursor = b;
                }
                Event::Receive(request.id, make(&request, ok.then_some(spans)))
            }
            3 => Event::Decision(input.word()?, input.word()?,
                input.label(&["accepted", "stale", "cancelled"])?, input.flag()?),
            4 => Event::Invalidate(input.word()?, match input.word()? {
                0 => false, 1 => true, _ => return None,
            }),
            5 => Event::Initial(input.view()?),
            6 => Event::Dispatch,
            7 => Event::Prepaint,
            8 => Event::Enter(input.label(&["sync", "preparation"])?),
            9 => Event::Leave(input.label(&["sync", "preparation"])?),
            10 => Event::Paint,
            11 => Event::Painted(input.view()?),
            12 => Event::Miss,
            13 => {
                let id = input.word()?;
                if index + 1 != n || stage != "gap" || step != 1001
                    || id != current.as_ref().map_or(0, |r| r.id) { return None; }
                Event::Clamp(id)
            }
            _ => return None,
        };
        events.push((at, event));
    }
    if !input.0.is_empty() || !matches!(events.last()?.1, Event::Clamp(_)) { return None; }
    Some(Tape(events.into_iter().peekable()))
}

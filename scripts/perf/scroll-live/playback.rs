// A submodule of live. Only the foreground owns this cursor.
use super::*;
use crate::{highlight::JobOutput, tape::{self, Event as E, Position, Tape}};

type Output = (JobOutput, Runs);
struct Playback {
    input: Tape<Output>,
    at: Position,
    on: bool,
    receiving: Option<u64>,
    follow: Option<(Arc<OnceLock<bool>>, bool)>,
}

thread_local! { static PLAYER: RefCell<Option<Playback>> = const { RefCell::new(None) }; }

pub fn active() -> bool { PLAYER.with_borrow(Option::is_some) }

pub(crate) fn install(input: Tape<Output>, on: bool) {
    let at = Position { index: 0, step: 0, stage: "initial" };
    assert!(PLAYER.replace(Some(Playback {
        input, on, at, receiving: None, follow: None,
    })).is_none());
}

pub fn preload(on: bool) {
    let Some(file) = std::env::var_os("REPLAY_FILE") else { return };
    let identity = std::env::var("REPLAY_IDENTITY").unwrap();
    let size = std::env::var("REPLAY_SIZE").unwrap().parse().unwrap();
    let input = tape::load(std::fs::File::open(file).unwrap(), std::io::stdin().lock(),
        identity.as_bytes(), size, JobOutput::playback).expect("invalid playback input");
    install(input, on);
}

// Move the already decoded output into the editor. Its own receipt hook
// must run before any other event. Never hold a borrow across resync.
pub(crate) fn next() -> Option<JobOutput> {
    PLAYER.with_borrow_mut(|slot| {
        let p = slot.as_mut()?;
        assert!(p.receiving.is_none());
        let Some((_, E::Receive(..))) = p.input.peek() else { return None };
        let E::Receive(id, (output, runs)) = p.input.consume(p.at, |_| true)
            .expect("unrepresentable receipt") else { unreachable!() };
        with(|s| {
            let ticket = s.active.as_ref().unwrap();
            assert_eq!(ticket.id, id);
            ticket.runs.set(runs).unwrap();
        });
        p.receiving = Some(id);
        Some(output)
    })
}

pub(super) fn observe(event: &Event) {
    PLAYER.with_borrow_mut(|slot| {
        let Some(p) = slot else { return };
        if let Some(id) = p.receiving.take() {
            assert!(matches!(event, Receive(actual, ..) if *actual == id));
            p.at.index += 1;
            return;
        }
        match event {
            Enter(Phase::Native | Phase::Raster) | Leave(Phase::Native | Phase::Raster) => return,
            Enter(Phase::Sync) | Leave(Phase::Sync) if !p.on => return,
            _ => {}
        }
        let expected = p.input.consume(p.at, |_| true).expect("unexpected foreground position");
        match (event, expected) {
            (Request(id, rev, a, b, parent), E::Request(job)) =>
                assert_eq!((*id, *rev, *a..*b, *parent),
                           (job.id, job.revision, job.window, job.parent)),
            (Cancel(a), E::Cancel(b)) => assert_eq!(*a, b),
            (Resync(id, rev, outcome, child), E::Decision(i, v, name, follow)) => {
                let actual = match outcome {
                    Outcome::Accepted => "accepted", Outcome::Cancelled => "cancelled",
                    Outcome::Stale => "stale",
                };
                assert_eq!((*id, *rev, actual), (i, v, name));
                assert!(p.follow.replace((child.clone(), follow)).is_none());
            }
            (Invalidate(id, changed), E::Invalidate(i, notified)) => {
                let (child, expected) = p.follow.take().unwrap();
                assert_eq!(child.get(), Some(&expected));
                assert_eq!((*id, *changed), (i, notified));
            }
            (Initial(view), E::Initial(want)) | (Painted(view), E::Painted(want)) => {
                // Check the source now. T140 compares every observed color,
                // borrowing count and glyph digest to the original live result.
                assert_eq!(view[..3], want[..3]);
                p.at.stage = "gap";
            }
            (Dispatch, E::Dispatch) => { p.at.step += 1; p.at.stage = "dispatch"; }
            (Prepaint, E::Prepaint) => p.at.stage = "prepaint",
            (Enter(Phase::Sync), E::Enter("sync")) | (Leave(Phase::Sync), E::Leave("sync"))
            | (Enter(Phase::Preparation), E::Enter("preparation"))
            | (Leave(Phase::Preparation), E::Leave("preparation")) => {}
            (Paint, E::Paint) => p.at.stage = "paint",
            (Miss, E::Miss) => p.at.stage = "gap",
            (Clamp(id), E::Clamp(want)) => {
                assert_eq!(*id, want);
                assert!(p.follow.is_none() && p.input.exhausted());
            }
            _ => panic!("foreground mismatch at {:?}", p.at),
        }
        p.at.index += 1;
    });
}

//! Kani proofs (`scripts/gate-approval-path.sh`). They are proofs of this
//! crate's code, exhaustive within the bounds each one states.

use crate::model::{KEY, World, rank, settled};
use crate::replay::interrupted_as;
use crate::{Interrupted, MAX_REPLAYS, Open, Replay, State};

/// Operations per sequence. A call's longest path is six operations that
/// change something (held, approved, started, [`MAX_REPLAYS`] replays,
/// settled: `every_step_moves_forward` is why there is no longer one), and
/// a shorter path is one of these sequences too, filled out with operations
/// the path does not offer. So six operations reach every state a call can
/// be in and take every step out of it.
const OPS: usize = 6;

/// For every sequence of [`OPS`] operations, with each write landing or not,
/// and for a call of either replay class, the promises [`World`] asserts
/// hold:
///
/// - a permit exists only once the row records the start, on a person's
///   approval or a standing policy's grant, for the call it was given for;
/// - a call that may change something gets one permit at most, and a call
///   that reads one plus at most [`MAX_REPLAYS`];
/// - a denied, cancelled or otherwise settled call never gets one;
/// - a write that did not land yields nothing;
/// - every step is one the row's trigger allows.
#[kani::proof]
#[kani::unwind(7)]
fn no_sequence_of_operations_breaks_the_path() {
    let mut world = World::new(kani::any());
    for _ in 0..OPS {
        world.apply(kani::any(), kani::any());
    }
    world.check();
}

/// Every allowed step goes forward, and none starts from a settled state:
/// a call's path cannot loop or resume.
#[kani::proof]
fn every_step_moves_forward() {
    let from: State = kani::any();
    let to: State = kani::any();
    if from.may_become(to) {
        assert!(rank(to) > rank(from));
        assert!(!settled(from));
    }
}

/// A settled call is not open, so the typed path offers it no step and no
/// permit; every other call is.
#[kani::proof]
fn a_settled_call_is_never_open() {
    let state: State = kani::any();
    assert!(Open::recorded(KEY, state).is_none() == settled(state));
}

/// A call runs again only when it read then, reads now and has replays
/// left; the attempt counts from 1 and never passes [`MAX_REPLAYS`]. The
/// class is taken as read from the journal: reading its spelling
/// (`Replay::recorded`) is tested, not proved.
#[kani::proof]
fn only_a_call_that_reads_runs_again() {
    let recorded: Replay = kani::any();
    let now: Option<Replay> = kani::any();
    let replayed: i64 = kani::any();
    let reads = recorded == Replay::Safe && now == Some(Replay::Safe);
    match interrupted_as(recorded, now, replayed) {
        Interrupted::RunAgain(attempt) => {
            assert!(reads && replayed < MAX_REPLAYS);
            assert!(attempt.number() == replayed + 1);
            assert!(attempt.number() <= MAX_REPLAYS);
        }
        Interrupted::GiveUp => {
            assert!(reads && replayed >= MAX_REPLAYS);
        }
        Interrupted::Uncertain => {
            assert!(!reads);
        }
    }
}

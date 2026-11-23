//! The approval path of a tool call (docs/verification/approval-path.md).
//!
//! A call the model asks for is first only a row: a reservation with no
//! effect. It runs once something with authority lets it: a person's
//! approval, or a standing policy the team or the thread's mode set. Running
//! takes a [`Permit`], which this crate alone builds, and only on that path.
//!
//! The crate does no I/O. The control plane reads a row's state, asks this
//! crate for a [`Step`], writes it as a compare-and-set, and gets what
//! follows only when the write changed the row ([`Step::written`]). What is
//! proved here is proved of this code; that the control plane's SQL and the
//! row's trigger agree with it is tested there, not proved.
#![forbid(unsafe_code)]

mod call;
#[cfg(any(test, kani))]
mod model;
#[cfg(kani)]
mod proofs;
mod replay;
mod state;

pub use call::{
    Approved, Authority, Call, Ended, Grant, Lost, Open, Pending, Permit, Proposed, Running, Step,
};
pub use replay::{Attempt, Interrupted, MAX_REPLAYS, Replay, interrupted};
pub use state::State;

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use crate::model::{KEY, Op, World, rank, settled};
    use crate::{Ended, Grant, Interrupted, MAX_REPLAYS, Open, Replay, State, interrupted};

    fn grant() -> impl Strategy<Value = Grant> {
        prop_oneof![
            Just(Grant::Auto),
            Just(Grant::AllowRule),
            Just(Grant::NoChange),
            Just(Grant::TaskGraph),
        ]
    }

    fn replay() -> impl Strategy<Value = Replay> {
        prop_oneof![Just(Replay::Safe), Just(Replay::Never)]
    }

    fn ended() -> impl Strategy<Value = Ended> {
        prop_oneof![
            Just(Ended::Done),
            Just(Ended::Failed),
            Just(Ended::Cancelled),
            Just(Ended::Uncertain),
        ]
    }

    fn op() -> impl Strategy<Value = Op> {
        prop_oneof![
            Just(Op::Hold),
            grant().prop_map(Op::Admit),
            Just(Op::Fail),
            Just(Op::Approve),
            Just(Op::Deny),
            Just(Op::Start),
            Just(Op::Refuse),
            ended().prop_map(Op::End),
            proptest::option::of(replay()).prop_map(Op::Recover),
            Just(Op::TurnEnds),
        ]
    }

    proptest! {
        /// The promises [`World`] asserts hold along any sequence of
        /// operations, whichever of their writes land.
        #[test]
        fn no_sequence_of_operations_breaks_the_path(
            class in replay(),
            ops in proptest::collection::vec((op(), any::<bool>()), 0..40),
        ) {
            let mut world = World::new(class);
            for (op, lands) in ops {
                world.apply(op, lands);
            }
            world.check();
        }

        /// A call runs again only when it read then, reads now, and has
        /// replays left; the attempt counts from 1.
        #[test]
        fn only_a_call_that_reads_runs_again(
            recorded in proptest::option::of(replay()),
            now in proptest::option::of(replay()),
            replayed in -3i64..10,
        ) {
            let decided = interrupted(recorded.map(Replay::as_str), now, replayed);
            let reads = recorded == Some(Replay::Safe) && now == Some(Replay::Safe);
            match decided {
                Interrupted::RunAgain(attempt) => {
                    prop_assert!(reads && replayed < MAX_REPLAYS);
                    prop_assert_eq!(attempt.number(), replayed + 1);
                }
                Interrupted::GiveUp => prop_assert!(reads && replayed >= MAX_REPLAYS),
                Interrupted::Uncertain => prop_assert!(!reads),
            }
        }
    }

    #[test]
    fn a_state_reads_back_as_the_row_spells_it() {
        for state in State::ALL {
            assert_eq!(State::recorded(state.as_str()), Some(state));
        }
        for spelling in ["", "Proposed", "pending", "expired", "running "] {
            assert_eq!(State::recorded(spelling), None, "{spelling:?}");
        }
    }

    /// The whole table of steps, as text: a change to it is a change to what
    /// a call may do, and shows here as a diff.
    #[test]
    fn the_steps_a_call_may_take() {
        let mut table = String::new();
        for from in State::ALL {
            let to: Vec<&str> = State::ALL
                .into_iter()
                .filter(|to| from.may_become(*to))
                .map(State::as_str)
                .collect();
            if !to.is_empty() {
                table.push_str(&format!("{} -> {}\n", from.as_str(), to.join(", ")));
            }
        }
        assert_eq!(
            table,
            "proposed -> pending_approval, denied, running, failed, cancelled\n\
             pending_approval -> approved, denied, cancelled\n\
             approved -> denied, running, cancelled\n\
             running -> denied, done, failed, uncertain, cancelled\n"
        );
    }

    #[test]
    fn every_step_moves_forward_and_a_settled_call_takes_none() {
        for from in State::ALL {
            for to in State::ALL {
                if from.may_become(to) {
                    assert!(rank(to) > rank(from), "{from:?} -> {to:?}");
                    assert!(!settled(from), "{from:?} is settled but moves");
                }
            }
            assert_eq!(
                Open::recorded(KEY, from).is_none(),
                settled(from),
                "{from:?}"
            );
        }
    }

    #[test]
    fn a_write_that_changed_no_row_yields_no_permit() {
        let Some(Open::Proposed(call)) = Open::recorded(KEY, State::Proposed) else {
            panic!("a proposed call is open");
        };
        assert!(call.admit(Grant::Auto).written(0).is_err());
        let Some(Open::Approved(call)) = Open::recorded(KEY, State::Approved) else {
            panic!("an approved call is open");
        };
        assert!(call.start().written(2).is_err());
    }
}

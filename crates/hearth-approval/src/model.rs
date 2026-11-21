//! One call's row, driven along the typed path by arbitrary operations. The
//! property tests and the Kani proofs both run it, so they check the same
//! promises of the same code.
//!
//! Each operation stands for something the control plane does: it reads the
//! row ([`Open::recorded`]), takes the step the path offers from there, and
//! writes it. A write may fail to land (another writer got there first);
//! the row then stays as it was and nothing follows from the step.

use crate::replay::interrupted_as;
use crate::{Authority, Ended, Grant, Interrupted, MAX_REPLAYS, Open, Permit, Replay, State, Step};

/// The call the model follows.
pub const KEY: u8 = 7;

#[derive(Clone, Copy, Debug)]
#[cfg_attr(kani, derive(kani::Arbitrary))]
pub enum Op {
    /// A proposed call is held for a person.
    Hold,
    /// A proposed call starts on a standing policy.
    Admit(Grant),
    /// A proposed call cannot be admitted at all and fails.
    Fail,
    /// A person approves.
    Approve,
    /// A person denies.
    Deny,
    /// An approved call starts.
    Start,
    /// A team's deny rule refuses the call, wherever it stands.
    Refuse,
    /// The started call ends.
    End(Ended),
    /// A new control plane finds the call running; the tool's class there
    /// is the operand (`None`: the tool is gone).
    Recover(Option<Replay>),
    /// The turn ends: a call that has not started is cancelled, a running
    /// one becomes uncertain. Written in bulk, not through the typed path.
    TurnEnds,
}

/// Nothing follows this state.
pub const fn settled(state: State) -> bool {
    matches!(
        state,
        State::Denied | State::Done | State::Failed | State::Uncertain | State::Cancelled
    )
}

/// How far along its path a call is. Every allowed step goes to a higher
/// rank, so a path is finite: at most three steps to a start and one to
/// settle, with [`MAX_REPLAYS`] replays between.
pub const fn rank(state: State) -> u8 {
    match state {
        State::Proposed => 0,
        State::PendingApproval => 1,
        State::Approved => 2,
        State::Running => 3,
        State::Denied | State::Done | State::Failed | State::Uncertain | State::Cancelled => 4,
    }
}

pub struct World {
    row: State,
    /// The replay class the call's first start recorded.
    class: Replay,
    replays: i64,
    permits: i64,
    person_approved: bool,
    started: bool,
    was_settled: bool,
}

impl World {
    pub fn new(class: Replay) -> Self {
        World {
            row: State::Proposed,
            class,
            replays: 0,
            permits: 0,
            person_approved: false,
            started: false,
            was_settled: false,
        }
    }

    pub fn apply(&mut self, op: Op, lands: bool) {
        if let Op::TurnEnds = op {
            let next = match self.row {
                State::Proposed | State::PendingApproval | State::Approved => State::Cancelled,
                State::Running => State::Uncertain,
                _ => return,
            };
            assert!(self.row.may_become(next));
            self.row = next;
            self.was_settled = true;
            return;
        }
        // A settled call is not open: no operation reaches it again.
        let Some(open) = Open::recorded(KEY, self.row) else {
            assert!(settled(self.row));
            return;
        };
        match (open, op) {
            (Open::Proposed(call), Op::Hold) => {
                self.write(call.hold(), lands);
            }
            (Open::Proposed(call), Op::Admit(grant)) => {
                if let Some(permit) = self.write(call.admit(grant), lands) {
                    self.started = true;
                    self.runs(permit, Authority::Policy(grant));
                }
            }
            (Open::Proposed(call), Op::Fail) => {
                self.write(call.fail(), lands);
            }
            (Open::Pending(call), Op::Approve) => {
                if self.write(call.approve(), lands).is_some() {
                    self.person_approved = true;
                }
            }
            (Open::Pending(call), Op::Deny) => {
                self.write(call.deny(), lands);
            }
            (Open::Approved(call), Op::Start) => {
                if let Some(permit) = self.write(call.start(), lands) {
                    self.started = true;
                    self.runs(permit, Authority::Person);
                }
            }
            (open, Op::Refuse) => {
                self.write(open.refuse(), lands);
            }
            (Open::Running(call), Op::End(how)) => {
                self.write(call.end(how), lands);
            }
            (Open::Running(call), Op::Recover(now)) => {
                match interrupted_as(self.class, now, self.replays) {
                    Interrupted::RunAgain(attempt) => {
                        assert!(self.class == Replay::Safe && now == Some(Replay::Safe));
                        assert!(attempt.number() == self.replays + 1);
                        self.replays += 1;
                        self.runs(call.again(attempt), Authority::Policy(Grant::NoChange));
                    }
                    Interrupted::GiveUp => {
                        self.write(call.end(Ended::Failed), lands);
                    }
                    Interrupted::Uncertain => {
                        self.write(call.end(Ended::Uncertain), lands);
                    }
                }
            }
            // The path offers no such step from where the call stands.
            _ => {}
        }
    }

    /// Write a step as the control plane does: it lands only on the state it
    /// started from, and only a step that landed yields what follows.
    fn write<T>(&mut self, step: Step<T>, lands: bool) -> Option<T> {
        assert!(step.from() == self.row, "a step starts where the row is");
        assert!(
            step.from().may_become(step.to()),
            "a step the row's trigger would refuse"
        );
        if lands {
            self.row = step.to();
            self.was_settled |= settled(self.row);
        }
        step.written(u64::from(lands)).ok()
    }

    /// A permit exists: the call may run. Every promise is checked here.
    fn runs(&mut self, permit: Permit<u8>, expected: Authority) {
        self.permits += 1;
        assert!(
            *permit.call() == KEY,
            "a permit runs the call it was given for"
        );
        assert!(permit.authority() == expected);
        assert!(
            self.row == State::Running && self.started,
            "nothing runs before its row records the start"
        );
        assert!(!self.was_settled, "a settled call never runs");
        if permit.authority() == Authority::Person {
            assert!(
                self.person_approved,
                "a person's permit needs their approval"
            );
        }
        assert!(self.permits == 1 + self.replays, "one start, then replays");
        assert!(self.replays <= MAX_REPLAYS);
        if self.class == Replay::Never {
            assert!(
                self.permits == 1,
                "a call that may change something runs once"
            );
        }
        // The effect would happen here; what is left is a running call.
        let _running = permit.spent();
    }

    /// What holds wherever a sequence stops.
    pub fn check(&self) {
        assert!(self.permits <= 1 + MAX_REPLAYS);
        assert!(self.started || self.permits == 0);
        if matches!(
            self.row,
            State::Proposed | State::PendingApproval | State::Approved
        ) {
            assert!(self.permits == 0 && !self.started);
        }
        if self.row == State::Approved {
            assert!(self.person_approved);
        }
        assert!(self.was_settled == settled(self.row));
    }
}

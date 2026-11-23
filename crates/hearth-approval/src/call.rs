//! A call on its way to running, typed by where it stands.
//!
//! The row is the truth. [`Open::recorded`] turns the state a row holds into
//! a typed call; each method on it decides one [`Step`]; the step yields what
//! comes next only once its write is confirmed ([`Step::written`]). Running
//! needs a [`Permit`], and the only steps that yield one start from a
//! proposed call a standing policy admits, an approved call, or a call that
//! only reads and was cut short ([`Call::again`]).

use std::marker::PhantomData;

use crate::replay::Attempt;
use crate::state::State;

/// The model asked for the call; nothing has run.
#[derive(Debug)]
pub enum Proposed {}
/// The call waits for a person.
#[derive(Debug)]
pub enum Pending {}
/// A person approved the call.
#[derive(Debug)]
pub enum Approved {}
/// The call was started.
#[derive(Debug)]
pub enum Running {}

/// A call `K` names, at stage `S`.
#[derive(Debug)]
pub struct Call<K, S> {
    key: K,
    stage: PhantomData<S>,
}

impl<K, S> Call<K, S> {
    fn at(key: K) -> Self {
        Call {
            key,
            stage: PhantomData,
        }
    }
}

/// A call that is not settled, as its row records it.
#[derive(Debug)]
pub enum Open<K> {
    Proposed(Call<K, Proposed>),
    Pending(Call<K, Pending>),
    Approved(Call<K, Approved>),
    Running(Call<K, Running>),
}

/// Who let a call run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Authority {
    /// A person: they approved this call, or it is their own command.
    Person,
    /// A standing policy admitted it with no person deciding.
    Policy(Grant),
}

impl Authority {
    /// As `tool.started` records it (`admitted_by`).
    pub const fn as_str(self) -> &'static str {
        match self {
            Authority::Person => "person",
            Authority::Policy(grant) => grant.as_str(),
        }
    }
}

/// The standing policy that admits a call without a person.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(kani, derive(kani::Arbitrary))]
pub enum Grant {
    /// The thread is in `auto` and the call stays inside its machine.
    Auto,
    /// The team's allow rules cover the call.
    AllowRule,
    /// The call changes nothing: its tool declares so, or its command is
    /// proved to only read.
    NoChange,
    /// The call writes only the machine's task graph.
    TaskGraph,
}

impl Grant {
    pub const fn as_str(self) -> &'static str {
        match self {
            Grant::Auto => "auto",
            Grant::AllowRule => "allow_rule",
            Grant::NoChange => "no_change",
            Grant::TaskGraph => "task_graph",
        }
    }
}

/// How a started call ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(kani, derive(kani::Arbitrary))]
pub enum Ended {
    Done,
    Failed,
    Cancelled,
    Uncertain,
}

impl Ended {
    const fn state(self) -> State {
        match self {
            Ended::Done => State::Done,
            Ended::Failed => State::Failed,
            Ended::Cancelled => State::Cancelled,
            Ended::Uncertain => State::Uncertain,
        }
    }
}

/// The capability to run one call. Nothing outside this crate builds one:
/// it comes from a confirmed step ([`Step::written`]), from [`Call::again`],
/// or is a person's own command ([`Permit::persons_own`]). It cannot be
/// copied, so one admission runs one call.
#[derive(Debug)]
#[must_use = "a permit is the right to run its call once"]
pub struct Permit<K> {
    key: K,
    authority: Authority,
}

impl<K> Permit<K> {
    /// For a command a person typed themselves: they are its authority, and
    /// no call row stands behind it.
    pub fn persons_own(key: K) -> Self {
        Permit {
            key,
            authority: Authority::Person,
        }
    }

    /// The call this permit runs.
    pub fn call(&self) -> &K {
        &self.key
    }

    pub fn authority(&self) -> Authority {
        self.authority
    }

    /// The call ran: what is left is a running call to settle.
    pub fn spent(self) -> Call<K, Running> {
        Call::at(self.key)
    }
}

/// The write of a step changed no row: the call was no longer in the state
/// the step started from, so nothing follows from it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Lost;

/// One state change, decided but not yet written. Write it as a
/// compare-and-set (`SET state = to WHERE state = from`), then confirm with
/// the number of rows that changed.
#[derive(Debug)]
#[must_use = "a step changes nothing until its write is confirmed"]
pub struct Step<T> {
    from: State,
    to: State,
    then: T,
}

impl<T> Step<T> {
    pub fn from(&self) -> State {
        self.from
    }

    pub fn to(&self) -> State {
        self.to
    }

    /// What the step leads to, when its write changed exactly the one row.
    pub fn written(self, rows: u64) -> Result<T, Lost> {
        if rows == 1 { Ok(self.then) } else { Err(Lost) }
    }
}

impl<K> Open<K> {
    /// The call as its row records it; `None` once it is settled, when
    /// nothing more can happen to it.
    pub fn recorded(key: K, state: State) -> Option<Self> {
        match state {
            State::Proposed => Some(Open::Proposed(Call::at(key))),
            State::PendingApproval => Some(Open::Pending(Call::at(key))),
            State::Approved => Some(Open::Approved(Call::at(key))),
            State::Running => Some(Open::Running(Call::at(key))),
            State::Denied | State::Done | State::Failed | State::Uncertain | State::Cancelled => {
                None
            }
        }
    }

    /// A team's deny rule refuses the call, wherever it stands: it ends
    /// denied and does not run (again).
    pub fn refuse(self) -> Step<()> {
        let from = match self {
            Open::Proposed(_) => State::Proposed,
            Open::Pending(_) => State::PendingApproval,
            Open::Approved(_) => State::Approved,
            Open::Running(_) => State::Running,
        };
        Step {
            from,
            to: State::Denied,
            then: (),
        }
    }
}

impl<K> Call<K, Proposed> {
    /// Hold it for a person.
    pub fn hold(self) -> Step<Call<K, Pending>> {
        Step {
            from: State::Proposed,
            to: State::PendingApproval,
            then: Call::at(self.key),
        }
    }

    /// Start it on a standing policy's authority, with no person deciding.
    pub fn admit(self, grant: Grant) -> Step<Permit<K>> {
        Step {
            from: State::Proposed,
            to: State::Running,
            then: Permit {
                key: self.key,
                authority: Authority::Policy(grant),
            },
        }
    }

    /// It cannot be admitted at all (no such tool, arguments cut off): it
    /// fails without running.
    pub fn fail(self) -> Step<()> {
        Step {
            from: State::Proposed,
            to: State::Failed,
            then: (),
        }
    }
}

impl<K> Call<K, Pending> {
    /// A person approves it.
    pub fn approve(self) -> Step<Call<K, Approved>> {
        Step {
            from: State::PendingApproval,
            to: State::Approved,
            then: Call::at(self.key),
        }
    }

    /// A person denies it.
    pub fn deny(self) -> Step<()> {
        Step {
            from: State::PendingApproval,
            to: State::Denied,
            then: (),
        }
    }
}

impl<K> Call<K, Approved> {
    /// Start it on the approval a person gave.
    pub fn start(self) -> Step<Permit<K>> {
        Step {
            from: State::Approved,
            to: State::Running,
            then: Permit {
                key: self.key,
                authority: Authority::Person,
            },
        }
    }
}

impl<K> Call<K, Running> {
    pub fn key(&self) -> &K {
        &self.key
    }

    /// Run it again after its control plane stopped in the middle of it. It
    /// stays running; the attempt is the proof that it only reads
    /// ([`interrupted`](crate::interrupted)).
    pub fn again(self, _attempt: Attempt) -> Permit<K> {
        Permit {
            key: self.key,
            authority: Authority::Policy(Grant::NoChange),
        }
    }

    /// Settle it.
    pub fn end(self, how: Ended) -> Step<()> {
        Step {
            from: State::Running,
            to: how.state(),
            then: (),
        }
    }
}

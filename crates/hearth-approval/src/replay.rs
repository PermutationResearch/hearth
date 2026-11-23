//! What recovery does with a call its control plane stopped in the middle
//! of: only a call that reads may run again, and only a few times.

/// Whether a call its control plane stopped in the middle of may run again.
/// Declared for every tool and recorded with each call when it starts
/// (`tool.started`), so recovery follows what was declared then.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(kani, derive(kani::Arbitrary))]
pub enum Replay {
    /// It only reads (or waits), so a second run changes nothing a first
    /// would not have. Run again after a restart, at most [`MAX_REPLAYS`]
    /// times.
    Safe,
    /// It may have changed something. Never run again: its result is
    /// uncertain and the turn stops for reconciliation.
    Never,
}

impl Replay {
    pub const fn as_str(self) -> &'static str {
        match self {
            Replay::Safe => "safe",
            Replay::Never => "never",
        }
    }

    /// The class a journal recorded. Calls started before classes were
    /// recorded have none, and count as never.
    pub fn recorded(value: Option<&str>) -> Replay {
        match value {
            Some("safe") => Replay::Safe,
            _ => Replay::Never,
        }
    }
}

/// How many times one call may run again after restarts.
pub const MAX_REPLAYS: i64 = 2;

/// One more run of a call that only reads. Only [`interrupted`] makes one,
/// so a call that may have changed something never gets a second permit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Attempt(i64);

impl Attempt {
    /// Which replay this is, from 1.
    pub const fn number(self) -> i64 {
        self.0
    }
}

/// What recovery does with a call its control plane stopped in the middle
/// of ([`interrupted`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Interrupted {
    /// Run it again.
    RunAgain(Attempt),
    /// It only reads, but was cut short too often: it fails, nothing needs
    /// reconciling, and the turn goes on.
    GiveUp,
    /// It may have had effects: never run again; reconcile.
    Uncertain,
}

/// Decide for an interrupted call: `recorded` is the class its first
/// `tool.started` recorded, `now` the tool's class in this control plane
/// (`None` when it no longer exists), and `replayed` how often it already
/// ran again. It runs again only when it was safe then and is safe now.
pub fn interrupted(recorded: Option<&str>, now: Option<Replay>, replayed: i64) -> Interrupted {
    interrupted_as(Replay::recorded(recorded), now, replayed)
}

/// [`interrupted`], for a class already read from the journal.
pub(crate) fn interrupted_as(recorded: Replay, now: Option<Replay>, replayed: i64) -> Interrupted {
    match (recorded, now) {
        (Replay::Safe, Some(Replay::Safe)) if replayed < MAX_REPLAYS => {
            Interrupted::RunAgain(Attempt(replayed + 1))
        }
        (Replay::Safe, Some(Replay::Safe)) => Interrupted::GiveUp,
        _ => Interrupted::Uncertain,
    }
}

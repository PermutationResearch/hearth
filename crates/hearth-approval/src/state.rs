//! The states a tool call's row holds (`thread_tool_calls.state`) and the
//! steps between them.

/// One state of a call, spelled as the row stores it ([`State::as_str`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[cfg_attr(kani, derive(kani::Arbitrary))]
pub enum State {
    /// The model asked for it. Nothing has run: this is the reservation.
    Proposed,
    /// It waits for a person.
    PendingApproval,
    /// A person approved it; it has not started.
    Approved,
    /// A person or a team's deny rule refused it. It did not run.
    Denied,
    /// It was started, once.
    Running,
    Done,
    Failed,
    /// It started and nobody knows how it ended.
    Uncertain,
    Cancelled,
}

impl State {
    pub const ALL: [State; 9] = [
        State::Proposed,
        State::PendingApproval,
        State::Approved,
        State::Denied,
        State::Running,
        State::Done,
        State::Failed,
        State::Uncertain,
        State::Cancelled,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            State::Proposed => "proposed",
            State::PendingApproval => "pending_approval",
            State::Approved => "approved",
            State::Denied => "denied",
            State::Running => "running",
            State::Done => "done",
            State::Failed => "failed",
            State::Uncertain => "uncertain",
            State::Cancelled => "cancelled",
        }
    }

    /// The state a row records, or `None` for a spelling no row may hold.
    pub fn recorded(text: &str) -> Option<State> {
        State::ALL.into_iter().find(|state| state.as_str() == text)
    }

    /// May a call in this state move to `next`? The same forward steps the
    /// row's trigger allows (`thread_tool_calls_forward`): a test in
    /// `hearth-control` reads the trigger's source and compares.
    pub const fn may_become(self, next: State) -> bool {
        use State::{
            Approved, Cancelled, Denied, Done, Failed, PendingApproval, Proposed, Running,
            Uncertain,
        };
        matches!(
            (self, next),
            (
                Proposed,
                PendingApproval | Running | Denied | Failed | Cancelled
            ) | (PendingApproval, Approved | Denied | Cancelled)
                | (Approved, Running | Denied | Cancelled)
                | (Running, Done | Failed | Uncertain | Cancelled | Denied)
        )
    }
}

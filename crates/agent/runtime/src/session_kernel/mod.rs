//! Replayable, provider-neutral session kernel contracts.
//!
//! The kernel is deliberately narrower than Company OS.  It owns the shape of
//! one running session and the invariants that make that session replayable;
//! the Company OS Postgres ledger remains the authority for tenancy, tasks,
//! approvals, spend, and external effects.  A host can therefore persist the
//! [`SessionEvent`] values in its existing journal and rebuild the exact same
//! [`SessionSnapshot`] for a Console, terminal, remote driver, or inspector.
//!
//! The module groups the five seams that need to agree on one lifecycle:
//!
//! * [`aggregate`] — ordered journal, replay, branch, and terminal authority;
//! * [`job`] — one bounded job with cooperative cancel and hard-kill states;
//! * [`director`] — a replayable continuation stack for multi-turn control;
//! * [`capability`] — provider/model compatibility facts with explicit
//!   `unknown` resolution;
//! * [`tool`] and [`transcript`] — structured tool and view lifecycles;
//! * [`projection`] — the typed session read model consumed by every surface.
//!
//! None of these types perform I/O or spawn work.  Concrete adapters are
//! expected to persist events and make a [`job::JobState::KillRequested`]
//! transition correspond to an actual process/container kill.

pub mod aggregate;
pub mod capability;
pub mod director;
pub mod job;
pub mod projection;
pub mod tool;
pub mod transcript;

pub use aggregate::SESSION_SCHEMA_V1;
pub use aggregate::{
    BranchMetadata, ContextCompaction, ProviderSelection, SessionAggregate, SessionError,
    SessionEvent, SessionEventKind, SessionId, SessionSnapshot, TerminalKind, TerminalState,
};
pub use capability::CAPABILITY_SCHEMA_V1;
pub use capability::{
    Capability, CapabilityEntry, CapabilityError, CapabilityKey, CapabilityResolution,
    CapabilitySource, CapabilityValue, ProviderCapabilityRegistry, ToolChoicePlan,
};
pub use director::DIRECTOR_SCHEMA_V1;
pub use director::{
    Continuation, DirectorContext, DirectorDecision, DirectorError, DirectorEvent,
    DirectorEventKind, DirectorFrame, DirectorId, DirectorRegistry, DirectorStack,
};
pub use job::JOB_SCHEMA_V1;
pub use job::{
    BoundedOutput, JobError, JobEvent, JobEventKind, JobId, JobLimits, JobRecord, JobRegistry,
    JobState, JobTerminal,
};
pub use projection::SESSION_PROJECTION_SCHEMA_V1;
pub use projection::{
    ProjectionError, ProjectionPatch, ProjectionRegistry, ProviderBinding, SessionProjection,
    SessionProjectionSnapshot,
};
pub use tool::TOOL_SCHEMA_V1;
pub use tool::{
    ToolCallId, ToolDiagnostic, ToolError, ToolIdentity, ToolIntent, ToolInvocation, ToolLifecycle,
    ToolLifecycleEvent, ToolLifecycleEventKind, ToolLifecycleState, ToolLimits, ToolReceipt,
    ToolReceiptStatus, ToolUsage,
};
pub use transcript::{
    verify_transcript, BlockId, BlockKind, BlockState, Transcript, TranscriptBlock,
    TranscriptEvent, TranscriptEventKind, TranscriptInvariantReport, TranscriptViolation,
};
pub use transcript::{TRANSCRIPT_INVARIANTS, TRANSCRIPT_SCHEMA_V1};

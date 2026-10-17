//! # hearth-agent-core
//!
//! Library-first embeddable agent lifecycle for Company OS.
//!
//! The shape (adopted from nanocodex — see per-module provenance headers):
//!
//! ```ignore
//! # use hearth_agent_core::{Agent, AgentError, Prompt, TurnCancellation, TurnExecutor};
//! # use hearth_agent_core::events::EventSink;
//! # struct MyExecutor;
//! # impl TurnExecutor for MyExecutor {
//! #     async fn execute(&mut self, p: Prompt, _: &EventSink, _: TurnCancellation) -> Result<String, AgentError> {
//! #         Ok(p.instruction)
//! #     }
//! # }
//! # async fn run(runtime: impl hearth_agent_core::AgentRuntime) -> Result<(), AgentError> {
//! let (agent, mut events) = Agent::builder(MyExecutor)
//!     .with_events()
//!     .build_on(runtime)?;
//! let turn = agent.prompt("do the thing").await?;   // returns immediately
//! // ... drive `events.recv()` elsewhere, or drop `events` entirely ...
//! let result = turn.result().await?;                 // typed final result
//! # Ok(())
//! # }
//! ```
//!
//! Hard boundaries, by design:
//! - **No Postgres, no tenancy, no capability plumbing.** Those belong to the
//!   embedder and to the [`TurnExecutor`] implementation it supplies.
//! - **No provider transport.** Phase 2 of the adoption plan delivers it as a
//!   `TurnExecutor` implementation; this crate compiles and tests without it.
//! - **No tool registry.** Executors dispatch tools; the lifecycle only
//!   carries their events.
//! - **Cancellation is kernel-owned.** [`Turn::cancel`] resolves the turn as
//!   cancelled; process-owning executors may declare a bounded drain window
//!   and use [`TurnCancellation`] to terminate owned child work before their
//!   future is dropped.
//! - **Observation is opt-in.** A direct agent uses a no-op sink; runtimes that
//!   expose ordered events call [`AgentBuilder::with_events`].

pub mod agent;
pub mod events;

pub use agent::{
    Agent, AgentBuilder, AgentError, AgentRuntime, DriverFuture, Prompt, Turn, TurnCancellation,
    TurnExecutor, TurnResult,
};
pub use events::{AgentEvent, AgentEventKind, AgentEvents, EventError, EventSink};

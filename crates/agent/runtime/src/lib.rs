//! One surface-neutral runtime session API over `hearth-agent-core`.
//!
//! Embedders supply a [`TurnExecutor`]; this crate owns the shared mechanics
//! around it: prompt acceptance, ordered event observation, cancellation,
//! exactly one driver-owned terminal, and agreement between the terminal event
//! and typed turn result.

use std::{
    future::{pending, Future},
    pin::Pin,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
};

use hearth_agent_core::{
    Agent, AgentError, AgentEvent, AgentEventKind, AgentEvents, AgentRuntime, DriverFuture, Turn,
    TurnExecutor, TurnResult,
};
use serde::{Deserialize, Serialize};

mod diagnostics;
pub mod resume;
/// Provider-neutral replayable session kernel.  This module is a materialized
/// projection over an append-only event journal; Company OS remains the
/// authority for tenancy, governance, and durable business aggregates.
pub mod session_kernel;

pub use diagnostics::{
    fold_projection, runtime_invariants, InvariantReport, InvariantStatus, Projection,
    ProjectionError, ProjectionSnapshot, RunSummaryProjection, RuntimeInvariantRegistry,
};

pub use hearth_agent_core::{EventSink, Prompt, TurnCancellation};

/// Tokio adapter for the runtime-neutral kernel driver.
///
/// Constructing this adapter only captures an already-active handle. The
/// canonical CLI creates its current-thread runtime after accepting stdin, so
/// this adapter cannot introduce pre-input runtime or thread-pool work.
#[derive(Clone)]
pub struct TokioRuntime {
    handle: tokio::runtime::Handle,
}

impl TokioRuntime {
    /// Captures the active Tokio runtime.
    pub fn current() -> Result<Self, AgentError> {
        tokio::runtime::Handle::try_current()
            .map(|handle| Self { handle })
            .map_err(|error| AgentError::RuntimeUnavailable(error.to_string()))
    }
}

impl AgentRuntime for TokioRuntime {
    type Delay = tokio::time::Sleep;

    fn spawn(&self, future: DriverFuture) -> Result<(), AgentError> {
        drop(self.handle.spawn(future));
        Ok(())
    }

    fn delay(&self, duration: std::time::Duration) -> Self::Delay {
        tokio::time::sleep(duration)
    }
}

/// Starts a core agent on the active Tokio runtime.
pub fn spawn_agent<E: TurnExecutor>(executor: E) -> Result<(Agent, AgentEvents), AgentError> {
    Agent::builder(executor)
        .with_events()
        .build_on(TokioRuntime::current()?)
}

/// Supported embedders of the same runtime contract.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RuntimeSurface {
    Console,
    HeadlessCli,
    Eval,
    MetaHarness,
    NativeWorker,
    ExternalWorker,
    ProtocolAdapter,
}

/// A terminal turn outcome. Ordinary executor failures are typed outcomes,
/// not runtime plumbing errors.
#[derive(Debug)]
pub enum RuntimeTerminal {
    Completed(TurnResult),
    Failed(AgentError),
}

impl RuntimeTerminal {
    #[must_use]
    pub const fn is_success(&self) -> bool {
        matches!(self, Self::Completed(_))
    }
}

/// A session-local identity for one accepted execution.
///
/// The id is deliberately opaque to callers and carries no tenancy, storage,
/// or provider meaning. A caller must retain it between [`Executor::submit`]
/// and [`Executor::terminal_result`].
#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
pub struct ExecutionId(u64);

impl ExecutionId {
    /// Creates an id from a substrate-local counter.
    ///
    /// Implementations of [`Executor`] may use this when they keep their own
    /// in-memory id allocator; ids have no meaning outside that executor.
    #[must_use]
    pub const fn new(value: u64) -> Self {
        Self(value)
    }

    #[must_use]
    pub const fn get(self) -> u64 {
        self.0
    }
}

impl std::fmt::Display for ExecutionId {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(formatter)
    }
}

/// Kernel-only input accepted by an [`Executor`].
#[derive(Clone, Debug)]
pub struct ExecutionRequest {
    pub prompt: Prompt,
}

impl From<Prompt> for ExecutionRequest {
    fn from(prompt: Prompt) -> Self {
        Self { prompt }
    }
}

impl From<String> for ExecutionRequest {
    fn from(prompt: String) -> Self {
        Self {
            prompt: Prompt::from(prompt),
        }
    }
}

impl From<&str> for ExecutionRequest {
    fn from(prompt: &str) -> Self {
        Self {
            prompt: Prompt::from(prompt),
        }
    }
}

/// One observation from an accepted execution.
#[derive(Debug)]
pub enum ExecutionObservation {
    /// The next ordered event from the kernel event stream.
    Event(AgentEvent),
    /// The terminal event was already observed; retrieve its typed outcome
    /// with [`Executor::terminal_result`].
    Complete,
}

/// Boxed future type used by the lifecycle seam.
pub type ExecutorFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Lifecycle seam for one execution substrate.
///
/// The contract intentionally contains only kernel/runtime values. It is the
/// place where a future execution substrate could be substituted, but this
/// crate currently exposes exactly one implementation: [`RuntimeSession`],
/// backed by the existing in-process `hearth-agent-core` driver. Product layers
/// remain responsible for tenancy, persistence, admission, and governance.
pub trait Executor: Send {
    /// Accepts one execution and returns its session-local id.
    fn submit(
        &mut self,
        request: ExecutionRequest,
    ) -> ExecutorFuture<'_, Result<ExecutionId, ExecutorError>>;

    /// Waits for the next ordered event, or reports that the terminal event
    /// was already observed.
    fn observe(
        &mut self,
        execution: ExecutionId,
    ) -> ExecutorFuture<'_, Result<ExecutionObservation, ExecutorError>>;

    /// Poll is an intentionally named alias for [`Self::observe`] so callers
    /// can use either the streaming or polling vocabulary without introducing
    /// a second lifecycle path.
    fn poll(
        &mut self,
        execution: ExecutionId,
    ) -> ExecutorFuture<'_, Result<ExecutionObservation, ExecutorError>> {
        self.observe(execution)
    }

    /// Requests cancellation. The boolean is `true` only for the first
    /// request, matching [`Turn::cancel`].
    fn cancel(&mut self, execution: ExecutionId) -> Result<bool, ExecutorError>;

    /// Requests a cooperative pause. The execution stays live and parks at
    /// its next model-call or tool-call boundary, emitting `turn.paused`;
    /// `true` only for the transition into the paused state.
    fn pause(&mut self, _execution: ExecutionId) -> Result<bool, ExecutorError> {
        Err(ExecutorError::UnsupportedOperation { operation: "pause" })
    }

    /// Lifts a pause; the execution continues from the boundary it parked at
    /// and emits `turn.resumed`. `true` only for the transition out of the
    /// paused state.
    fn resume(&mut self, _execution: ExecutionId) -> Result<bool, ExecutorError> {
        Err(ExecutorError::UnsupportedOperation {
            operation: "resume",
        })
    }

    /// Retrieves the typed terminal outcome after its terminal event has been
    /// observed.
    fn terminal_result(
        &mut self,
        execution: ExecutionId,
    ) -> ExecutorFuture<'_, Result<RuntimeTerminal, ExecutorError>>;
}

#[derive(Debug, thiserror::Error)]
pub enum ExecutorError {
    #[error("execution was not accepted: {0}")]
    NotAccepted(#[source] AgentError),
    #[error("execution {0} is not active")]
    UnknownExecution(ExecutionId),
    #[error("execution {execution} is already active")]
    Busy { execution: ExecutionId },
    #[error(
        "execution {execution} event stream ended before a terminal event after sequence {last_seq}"
    )]
    MissingTerminal {
        execution: ExecutionId,
        last_seq: u64,
    },
    #[error("execution {execution} has no observed terminal event")]
    NotTerminal { execution: ExecutionId },
    #[error("execution terminal {terminal:?} disagreed with typed result {result_kind}")]
    TerminalMismatch {
        execution: ExecutionId,
        terminal: AgentEventKind,
        result_kind: &'static str,
    },
    #[error("executor does not support the {operation} operation")]
    UnsupportedOperation { operation: &'static str },
}

#[derive(Debug, thiserror::Error)]
pub enum RuntimeError {
    #[error("runtime rejected the turn before acceptance: {0}")]
    NotAccepted(#[source] AgentError),
    #[error("executor lifecycle failed: {0}")]
    Executor(#[source] ExecutorError),
    #[error("runtime event observer failed: {0}")]
    Observer(#[source] anyhow::Error),
    #[error("runtime event stream ended before a terminal event after sequence {last_seq}")]
    MissingTerminal { last_seq: u64 },
    #[error("runtime terminal {terminal:?} disagreed with typed result {result_kind}")]
    TerminalMismatch {
        terminal: AgentEventKind,
        result_kind: &'static str,
    },
}

fn runtime_error_from_executor(error: ExecutorError) -> RuntimeError {
    match error {
        ExecutorError::NotAccepted(error) => RuntimeError::NotAccepted(error),
        ExecutorError::MissingTerminal { last_seq, .. } => {
            RuntimeError::MissingTerminal { last_seq }
        }
        ExecutorError::TerminalMismatch {
            terminal,
            result_kind,
            ..
        } => RuntimeError::TerminalMismatch {
            terminal,
            result_kind,
        },
        error => RuntimeError::Executor(error),
    }
}

/// A persistent single-session runtime. Calls execute sequentially through the
/// kernel-owned driver and share the executor's conversation state.
pub struct RuntimeSession {
    surface: RuntimeSurface,
    agent: Agent,
    events: AgentEvents,
    next_execution_id: u64,
    active_execution: Option<ActiveExecution>,
    diagnostics_enabled: bool,
    /// Advisory diagnostics from the most recently observed turn. This is
    /// intentionally in-memory and never replaces a Company OS ledger.
    last_invariant_reports: Vec<InvariantReport>,
    last_projection: Option<ProjectionSnapshot>,
}

struct ActiveExecution {
    id: ExecutionId,
    turn: Turn,
    terminal: Option<AgentEventKind>,
    last_seq: u64,
    // Shared with the awaiting future's drop guard so settlement can be retried.
    abandoned: Arc<AtomicBool>,
}

/// Cancels an abandoned convenience call and leaves its execution recoverable.
struct CancelTurnOnDrop {
    cancellation: Option<TurnCancellation>,
    abandoned: Arc<AtomicBool>,
}

impl CancelTurnOnDrop {
    fn disarm(&mut self) {
        self.cancellation = None;
    }
}

impl Drop for CancelTurnOnDrop {
    fn drop(&mut self) {
        if let Some(cancellation) = self.cancellation.take() {
            self.abandoned.store(true, Ordering::Release);
            cancellation.cancel();
        }
    }
}

impl Drop for ActiveExecution {
    /// A session dropped mid-turn leaves no one to observe or settle that
    /// turn; cancel it instead of letting the driver run it unobserved.
    fn drop(&mut self) {
        if self.terminal.is_none() {
            self.turn.cancel();
        }
    }
}

impl ActiveExecution {
    fn observe(&mut self, event: &AgentEvent) {
        self.last_seq = event.seq;
        if event.kind.is_terminal() {
            self.terminal = Some(event.kind);
        }
    }
}

fn terminal_kind(
    active: Option<&ActiveExecution>,
    execution: ExecutionId,
) -> Result<AgentEventKind, ExecutorError> {
    let active = active
        .filter(|active| active.id == execution)
        .ok_or(ExecutorError::UnknownExecution(execution))?;
    active
        .terminal
        .ok_or(ExecutorError::NotTerminal { execution })
}

impl RuntimeSession {
    pub fn new<E: TurnExecutor>(
        surface: RuntimeSurface,
        session_id: impl AsRef<str>,
        executor: E,
    ) -> Result<Self, AgentError> {
        let (agent, events) = Agent::builder(executor)
            .session_id(session_id.as_ref())
            .with_events()
            .build_on(TokioRuntime::current()?)?;
        Ok(Self {
            surface,
            agent,
            events,
            next_execution_id: 1,
            active_execution: None,
            diagnostics_enabled: true,
            last_invariant_reports: Vec::new(),
            last_projection: None,
        })
    }

    #[must_use]
    pub const fn surface(&self) -> RuntimeSurface {
        self.surface
    }

    /// Returns advisory component-owned invariant results for the last
    /// completed or failed turn observed by this session.
    #[must_use]
    pub fn last_invariant_reports(&self) -> &[InvariantReport] {
        &self.last_invariant_reports
    }

    /// Returns the disposable versioned run-summary projection for the last
    /// observed turn. PostgreSQL/event ledgers remain the source of truth.
    #[must_use]
    pub fn last_projection(&self) -> Option<&ProjectionSnapshot> {
        self.last_projection.as_ref()
    }

    /// Disables the disposable event-vector/invariant/projection pass for a
    /// result-only embedder. The ordered event stream remains available to the
    /// caller; this only prevents the runtime from retaining a second copy of
    /// every event after the caller has observed it.
    #[must_use]
    pub fn without_diagnostics(mut self) -> Self {
        self.diagnostics_enabled = false;
        self
    }

    /// Runs one turn without an external cancellation signal.
    pub async fn run_turn(
        &mut self,
        prompt: impl Into<String>,
        observe: impl FnMut(&AgentEvent) -> anyhow::Result<()>,
    ) -> Result<RuntimeTerminal, RuntimeError> {
        self.run_turn_with_cancel(prompt, observe, pending()).await
    }

    /// Runs one turn and requests kernel cancellation when `cancel` resolves.
    /// Event observation continues through the driver-owned terminal so every
    /// accepted turn has one visible final state. Dropping the awaiting future
    /// cancels its turn; the next submission settles that abandoned execution
    /// before accepting new work.
    pub async fn run_turn_with_cancel<C>(
        &mut self,
        prompt: impl Into<String>,
        mut observe: impl FnMut(&AgentEvent) -> anyhow::Result<()>,
        cancel: C,
    ) -> Result<RuntimeTerminal, RuntimeError>
    where
        C: Future<Output = ()>,
    {
        let execution = Executor::submit(self, ExecutionRequest::from(prompt.into()))
            .await
            .map_err(runtime_error_from_executor)?;
        // If this future is dropped before the terminal event (for example
        // the HTTP request that awaits it goes away), cancel the unobserved
        // work and leave its settlement to the next submission.
        let active = self
            .active_execution
            .as_ref()
            .expect("submitted execution is active");
        let mut abandon_guard = CancelTurnOnDrop {
            cancellation: Some(active.turn.cancellation()),
            abandoned: Arc::clone(&active.abandoned),
        };
        tokio::pin!(cancel);
        let mut cancellation_requested = false;
        let mut observer_error = None;
        let mut observed_events = self.diagnostics_enabled.then(Vec::new);
        loop {
            tokio::select! {
                biased;
                () = &mut cancel, if !cancellation_requested => {
                    cancellation_requested = true;
                    Executor::cancel(self, execution).map_err(runtime_error_from_executor)?;
                }
                observation = Executor::observe(self, execution) => {
                    let event = match observation.map_err(runtime_error_from_executor)? {
                        ExecutionObservation::Event(event) => event,
                        ExecutionObservation::Complete => break,
                    };
                    if let Some(observed_events) = observed_events.as_mut() {
                        observed_events.push(event.clone());
                    }
                    if observer_error.is_none() {
                        if let Err(error) = observe(&event) {
                            Executor::cancel(self, execution)
                                .map_err(runtime_error_from_executor)?;
                            cancellation_requested = true;
                            observer_error = Some(error);
                        }
                    }
                    if event.kind.is_terminal() {
                        break;
                    }
                }
            }
        }
        let result = Executor::terminal_result(self, execution)
            .await
            .map_err(runtime_error_from_executor)?;
        abandon_guard.disarm();
        if let Some(observed_events) = observed_events {
            self.last_invariant_reports = runtime_invariants().evaluate(&observed_events);
            self.last_projection = fold_projection(&RunSummaryProjection, &observed_events).ok();
        } else {
            self.last_invariant_reports.clear();
            self.last_projection = None;
        }
        if let Some(error) = observer_error {
            return Err(RuntimeError::Observer(error));
        }
        Ok(result)
    }
}

/// The canonical in-process executor. This alias keeps the implementation
/// name explicit for callers adopting the seam while retaining the existing
/// `RuntimeSession` API used by all current product surfaces.
pub type InProcessExecutor = RuntimeSession;

impl Executor for RuntimeSession {
    fn submit(
        &mut self,
        request: ExecutionRequest,
    ) -> ExecutorFuture<'_, Result<ExecutionId, ExecutorError>> {
        Box::pin(async move {
            let abandoned = self
                .active_execution
                .as_ref()
                .filter(|active| active.abandoned.load(Ordering::Acquire))
                .map(|active| active.id);
            if let Some(execution) = abandoned {
                // Keep the execution record across awaits: dropping this submission
                // must leave the next caller able to finish the same settlement.
                while let ExecutionObservation::Event(event) = self.observe(execution).await? {
                    if event.kind.is_terminal() {
                        break;
                    }
                }
                self.terminal_result(execution).await?;
            }
            if let Some(active) = self.active_execution.as_ref() {
                return Err(ExecutorError::Busy {
                    execution: active.id,
                });
            }
            let turn = self
                .agent
                .prompt(request.prompt)
                .await
                .map_err(ExecutorError::NotAccepted)?;
            let id = ExecutionId(self.next_execution_id);
            self.next_execution_id = self.next_execution_id.saturating_add(1);
            self.active_execution = Some(ActiveExecution {
                id,
                turn,
                terminal: None,
                last_seq: 0,
                abandoned: Arc::new(AtomicBool::new(false)),
            });
            Ok(id)
        })
    }

    fn observe(
        &mut self,
        execution: ExecutionId,
    ) -> ExecutorFuture<'_, Result<ExecutionObservation, ExecutorError>> {
        Box::pin(async move {
            let (last_seq, terminal) = self
                .active_execution
                .as_ref()
                .filter(|active| active.id == execution)
                .map(|active| (active.last_seq, active.terminal))
                .ok_or(ExecutorError::UnknownExecution(execution))?;
            if terminal.is_some() {
                return Ok(ExecutionObservation::Complete);
            }
            let event = self
                .events
                .recv()
                .await
                .ok_or(ExecutorError::MissingTerminal {
                    execution,
                    last_seq,
                })?;
            if let Some(active) = self.active_execution.as_mut() {
                active.observe(&event);
            }
            Ok(ExecutionObservation::Event(event))
        })
    }

    fn cancel(&mut self, execution: ExecutionId) -> Result<bool, ExecutorError> {
        let active = self
            .active_execution
            .as_ref()
            .filter(|active| active.id == execution)
            .ok_or(ExecutorError::UnknownExecution(execution))?;
        Ok(active.turn.cancel())
    }

    fn pause(&mut self, execution: ExecutionId) -> Result<bool, ExecutorError> {
        let active = self
            .active_execution
            .as_ref()
            .filter(|active| active.id == execution)
            .ok_or(ExecutorError::UnknownExecution(execution))?;
        if active.terminal.is_some() {
            // Already over: nothing to park.
            return Ok(false);
        }
        Ok(active.turn.pause())
    }

    fn resume(&mut self, execution: ExecutionId) -> Result<bool, ExecutorError> {
        let active = self
            .active_execution
            .as_ref()
            .filter(|active| active.id == execution)
            .ok_or(ExecutorError::UnknownExecution(execution))?;
        Ok(active.turn.resume())
    }

    fn terminal_result(
        &mut self,
        execution: ExecutionId,
    ) -> ExecutorFuture<'_, Result<RuntimeTerminal, ExecutorError>> {
        Box::pin(async move {
            let terminal = terminal_kind(self.active_execution.as_ref(), execution)?;
            let result = self
                .active_execution
                .as_mut()
                .expect("active execution checked above")
                .turn
                .wait()
                .await;
            let _active = self
                .active_execution
                .take()
                .expect("active execution remains until terminal retrieval");
            match (terminal, result) {
                (AgentEventKind::RunCompleted, Ok(result)) => {
                    Ok(RuntimeTerminal::Completed(result))
                }
                (AgentEventKind::RunFailed, Err(error)) => Ok(RuntimeTerminal::Failed(error)),
                (terminal, Ok(_)) => Err(ExecutorError::TerminalMismatch {
                    execution,
                    terminal,
                    result_kind: "success",
                }),
                (terminal, Err(_)) => Err(ExecutorError::TerminalMismatch {
                    execution,
                    terminal,
                    result_kind: "failure",
                }),
            }
        })
    }
}

//! Owned agent lifecycle: cheap cloneable handle, typed `Turn`, driver task.
//!
//! ## Provenance (Apache-2.0 §4)
//!
//! Derived from nanocodex `crates/nanocodex/src/agent.rs`, pinned at commit
//! `81386c9885c96c91fba235d634e391b198e660f1`
//! (<https://github.com/gakonst/nanocodex>, `MIT OR Apache-2.0`,
//! Copyright (c) 2026 Nanocodex Contributors). Vendored reference source lives
//! at `third_party/nanocodex/`; see its `PROVENANCE.md`.
//!
//! **Modifications from upstream:**
//! - Turn execution sits behind the [`TurnExecutor`] trait instead of a
//!   `tower::Service` over upstream's Responses WebSocket stack. The adoption
//!   plan's Phase 2 transport implements this trait; Company OS durability
//!   (tool-cycle journal, `provider_recovery`) plugs in behind it, replacing
//!   upstream's reconnect-and-replay model, which is deliberately not ported.
//! - No `ModelConfig`/API-key coupling: the executor owns provider concerns.
//!   Upstream's `workspace` path plumbing and telemetry spans are also left to
//!   the executor rather than baked into the driver.
//! - `AgentBuilder` replaces the three upstream `build()` monomorphizations.
//!
//! Ported unchanged: the `(handle, events)` construction shape, the bounded
//! command queue, prompt validation before enqueue, `Turn` resolving through a
//! oneshot, driver shutdown when every handle is dropped, and drop-safe result
//! delivery (`drop(result.send(..))`).

use std::{
    future::Future,
    pin::Pin,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::Duration,
};

use event_listener::Event;
use futures_channel::{mpsc, oneshot};
use futures_util::{
    future::{select, Either},
    pin_mut, SinkExt, StreamExt,
};

use crate::events::{AgentEvents, EventSink};

/// Queued-turn backpressure limit, matching upstream's `COMMAND_CAPACITY`.
const COMMAND_CAPACITY: usize = 8;

#[derive(Debug, thiserror::Error)]
pub enum AgentError {
    #[error("prompt instruction must not be empty")]
    EmptyPrompt,
    #[error("agent driver has stopped and no longer accepts prompts")]
    DriverStopped,
    #[error("agent driver stopped before completing this turn")]
    TurnStopped,
    #[error("turn was cancelled")]
    Cancelled,
    #[error("agent runtime is unavailable: {0}")]
    RuntimeUnavailable(String),
    #[error("turn failed: {0}")]
    Turn(String),
    /// The provider outcome of this turn is externally ambiguous and the
    /// transport cannot prove it either way. The turn must NOT be blindly
    /// retried; an operator (or an idempotency-capable broker) has to
    /// reconcile the real outcome first. Typed separately from [`Self::Turn`]
    /// precisely so embedders cannot treat it as an ordinary retryable error.
    #[error("turn requires reconciliation: {0}")]
    ReconciliationRequired(String),
}

/// One user turn submitted to the agent.
#[derive(Clone, Debug)]
pub struct Prompt {
    pub instruction: String,
}

impl<T: Into<String>> From<T> for Prompt {
    fn from(instruction: T) -> Self {
        Self {
            instruction: instruction.into(),
        }
    }
}

/// Final result of a completed turn.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct TurnResult {
    pub final_message: String,
}

impl TurnResult {
    /// Constructs a completed turn result for an executor implementation.
    #[must_use]
    pub fn new(final_message: impl Into<String>) -> Self {
        Self {
            final_message: final_message.into(),
        }
    }
}

/// Completion handle for an accepted turn.
///
/// Returned immediately by [`Agent::prompt`]; the driver proceeds
/// independently. Dropping the handle abandons interest in the result without
/// cancelling the turn.
pub struct Turn {
    result: oneshot::Receiver<Result<TurnResult, AgentError>>,
    cancellation: TurnCancellation,
}

impl Turn {
    /// Requests cancellation of this turn.
    ///
    /// Returns `true` only for the first cancellation request. The driver
    /// resolves the result as [`AgentError::Cancelled`], and remains available
    /// for later turns. Executors may declare a bounded cleanup drain before
    /// their in-flight future is dropped.
    pub fn cancel(&self) -> bool {
        self.cancellation.cancel()
    }

    /// Requests a cooperative pause of this turn at its next boundary. See
    /// [`TurnCancellation::pause`].
    #[must_use]
    pub fn pause(&self) -> bool {
        self.cancellation.pause()
    }

    /// Lifts a pause. See [`TurnCancellation::resume`].
    pub fn resume(&self) -> bool {
        self.cancellation.resume()
    }

    /// Whether this turn is currently paused.
    #[must_use]
    pub fn is_paused(&self) -> bool {
        self.cancellation.is_paused()
    }

    /// Returns a cloneable cancellation capability independent of result
    /// ownership.
    ///
    /// Promise-based hosts move the turn into a result future while retaining
    /// this handle so a later UI action can still cancel the in-flight work.
    #[must_use]
    pub fn cancellation(&self) -> TurnCancellation {
        self.cancellation.clone()
    }

    /// Returns whether cancellation has been requested.
    #[must_use]
    pub fn is_cancelled(&self) -> bool {
        self.cancellation.is_cancelled()
    }

    /// Waits for and returns the final typed turn result.
    ///
    /// # Errors
    ///
    /// Returns the turn's failure, or [`AgentError::TurnStopped`] if the
    /// driver stopped before completing it.
    pub async fn result(self) -> Result<TurnResult, AgentError> {
        self.result.await.map_err(|_| AgentError::TurnStopped)?
    }

    /// Waits for the final result without consuming the completion handle.
    ///
    /// Runtime owners that keep a turn in an execution record use this form
    /// so a cancelled caller can be dropped without abandoning the record
    /// itself. The receiver is single-use; a second call after this method has
    /// completed is not meaningful.
    pub async fn wait(&mut self) -> Result<TurnResult, AgentError> {
        (&mut self.result)
            .await
            .map_err(|_| AgentError::TurnStopped)?
    }
}

/// Cloneable cancellation capability for one accepted turn.
///
/// The driver enforces cancellation even when an executor does not poll this
/// capability. Executors also receive a clone so they can stop owned child
/// work cooperatively before their future is dropped.
#[derive(Clone)]
pub struct TurnCancellation {
    cancelled: Arc<AtomicBool>,
    /// Cooperative pause. A paused turn is still live: the executor parks at
    /// its next boundary (before a model call or a tool call) with all
    /// pending state intact, and continues from there on resume. Nothing is
    /// committed to history while parked, so a cancel during a pause leaves
    /// no half-recorded exchange behind.
    paused: Arc<AtomicBool>,
    notify: Arc<Event>,
}

impl TurnCancellation {
    /// Creates an uncancelled capability for direct executor integration.
    ///
    /// Normal callers receive this through [`Turn`]; adapter conformance tests
    /// and higher-level runtime owners may construct one when invoking a
    /// [`TurnExecutor`] directly.
    #[must_use]
    pub fn new() -> Self {
        Self {
            cancelled: Arc::new(AtomicBool::new(false)),
            paused: Arc::new(AtomicBool::new(false)),
            notify: Arc::new(Event::new()),
        }
    }

    /// Requests a cooperative pause. Returns `true` only for the transition
    /// from running to paused; a pause request on a cancelled turn is refused
    /// (`false`) because there is nothing left to resume.
    pub fn pause(&self) -> bool {
        if self.is_cancelled() {
            return false;
        }
        !self.paused.swap(true, Ordering::AcqRel)
    }

    /// Lifts a pause. Returns `true` only for the transition from paused to
    /// running.
    pub fn resume(&self) -> bool {
        let was_paused = self.paused.swap(false, Ordering::AcqRel);
        if was_paused {
            self.notify.notify(usize::MAX);
        }
        was_paused
    }

    /// Returns whether a pause is currently requested.
    #[must_use]
    pub fn is_paused(&self) -> bool {
        self.paused.load(Ordering::Acquire)
    }

    /// Parks until the turn is no longer paused. Resolves `Err(Cancelled)` if
    /// cancellation arrives while parked; cancellation always wins.
    pub async fn wait_while_paused(&self) -> Result<(), AgentError> {
        loop {
            if self.is_cancelled() {
                return Err(AgentError::Cancelled);
            }
            if !self.is_paused() {
                return Ok(());
            }
            let notified = self.notify.listen();
            if self.is_cancelled() {
                return Err(AgentError::Cancelled);
            }
            if !self.is_paused() {
                return Ok(());
            }
            notified.await;
        }
    }

    /// Requests cancellation through a retained host capability.
    ///
    /// Returns `true` only for the first request, matching [`Turn::cancel`].
    pub fn cancel(&self) -> bool {
        let first = !self.cancelled.swap(true, Ordering::AcqRel);
        if first {
            self.notify.notify(usize::MAX);
        }
        first
    }

    /// Returns whether cancellation has been requested.
    #[must_use]
    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Acquire)
    }

    /// Waits until cancellation is requested.
    pub async fn cancelled(&self) {
        loop {
            let notified = self.notify.listen();
            if self.is_cancelled() {
                return;
            }
            notified.await;
        }
    }
}

impl Default for TurnCancellation {
    fn default() -> Self {
        Self::new()
    }
}

/// Executes one turn against a model provider.
///
/// This is the seam between the embeddable lifecycle and everything Company
/// OS: the Phase 2 transport, the governed tool registry, and the durability
/// journal all live behind an implementation of this trait. The driver
/// guarantees turns execute strictly one at a time in submission order, so
/// implementations may hold per-session state (conversation history,
/// `previous_response_id`) without interior locking.
pub trait TurnExecutor: Send + 'static {
    /// Maximum time the driver should let this executor drain owned resources
    /// after cancellation. The typed turn result remains `Cancelled`.
    ///
    /// The default preserves immediate cancellation for ordinary or
    /// non-cooperative executors. Process-owning adapters must opt in with a
    /// finite bound and observe the supplied [`TurnCancellation`].
    fn cancellation_drain_timeout(&self) -> Duration {
        Duration::ZERO
    }

    /// Runs one turn to completion, emitting progress on `events`.
    ///
    /// The driver emits `run.started` / `run.completed` / `run.failed` itself;
    /// executors emit the intermediate events (deltas, tool calls, messages).
    fn execute(
        &mut self,
        prompt: Prompt,
        events: &EventSink,
        cancellation: TurnCancellation,
    ) -> impl std::future::Future<Output = Result<String, AgentError>> + Send;
}

/// Runtime operations required by the lifecycle driver.
///
/// The kernel owns ordering, cancellation, and terminal semantics. A concrete
/// adapter owns task spawning and clocks. Keeping this two-method seam here
/// lets the same lifecycle run on Tokio, another async executor, or an
/// embedder-provided scheduler without linking any one runtime into the core.
pub trait AgentRuntime: Clone + Send + 'static {
    type Delay: Future<Output = ()> + Send + 'static;

    /// Starts one owned driver future.
    fn spawn(&self, future: DriverFuture) -> Result<(), AgentError>;

    /// Creates a lazy delay used only for bounded cancellation cleanup.
    fn delay(&self, duration: Duration) -> Self::Delay;
}

/// Type-erased driver future accepted by a runtime adapter.
pub type DriverFuture = Pin<Box<dyn Future<Output = ()> + Send + 'static>>;

enum Command {
    Prompt {
        prompt: Prompt,
        result: oneshot::Sender<Result<TurnResult, AgentError>>,
        cancellation: TurnCancellation,
    },
}

/// Cheap, cloneable command handle for an owned agent driver.
#[derive(Clone)]
pub struct Agent {
    commands: mpsc::Sender<Command>,
}

impl Agent {
    /// Builds a running agent on an explicit runtime adapter.
    pub fn new<E: TurnExecutor, R: AgentRuntime>(
        executor: E,
        runtime: R,
    ) -> Result<(Self, AgentEvents), AgentError> {
        AgentBuilder::new(executor).build_on(runtime)
    }

    /// Starts configuring an agent.
    #[must_use]
    pub fn builder<E: TurnExecutor>(executor: E) -> AgentBuilder<E> {
        AgentBuilder::new(executor)
    }

    /// Accepts a prompt and immediately returns its turn handle.
    ///
    /// # Errors
    ///
    /// Returns [`AgentError::EmptyPrompt`] for an empty instruction, or
    /// [`AgentError::DriverStopped`] if the driver is gone.
    pub async fn prompt(&self, prompt: impl Into<Prompt>) -> Result<Turn, AgentError> {
        let prompt = prompt.into();
        if prompt.instruction.is_empty() {
            return Err(AgentError::EmptyPrompt);
        }
        let (result, receiver) = oneshot::channel();
        let cancellation = TurnCancellation::new();
        let mut commands = self.commands.clone();
        if commands
            .send(Command::Prompt {
                prompt,
                result,
                cancellation: cancellation.clone(),
            })
            .await
            .is_err()
        {
            return Err(AgentError::DriverStopped);
        }
        Ok(Turn {
            result: receiver,
            cancellation,
        })
    }
}

/// Builder for a running agent.
pub struct AgentBuilder<E> {
    executor: E,
    session_id: Option<String>,
    events_enabled: bool,
}

impl<E: TurnExecutor> AgentBuilder<E> {
    #[must_use]
    pub fn new(executor: E) -> Self {
        Self {
            executor,
            session_id: None,
            events_enabled: false,
        }
    }

    /// Pins the session id stamped on every event; defaults to a fresh one.
    #[must_use]
    pub fn session_id(mut self, session_id: impl Into<String>) -> Self {
        self.session_id = Some(session_id.into());
        self
    }

    /// Enables the ordered event stream for an observing runtime surface.
    /// Result-only agents keep the default no-op sink.
    #[must_use]
    pub fn with_events(mut self) -> Self {
        self.events_enabled = true;
        self
    }

    /// Spawns the driver through an explicit runtime adapter.
    pub fn build_on<R: AgentRuntime>(self, runtime: R) -> Result<(Agent, AgentEvents), AgentError> {
        let session_id = self.session_id.unwrap_or_else(new_session_id);
        let (events, event_stream) = if self.events_enabled {
            EventSink::channel(session_id)
        } else {
            EventSink::noop(session_id)
        };
        let (commands, receiver) = mpsc::channel(COMMAND_CAPACITY);
        runtime.spawn(Box::pin(drive(
            receiver,
            events,
            self.executor,
            runtime.clone(),
        )))?;
        Ok((Agent { commands }, event_stream))
    }
}

/// Drives queued turns strictly in order until every handle is dropped.
async fn drive<E: TurnExecutor, R: AgentRuntime>(
    mut commands: mpsc::Receiver<Command>,
    events: EventSink,
    mut executor: E,
    runtime: R,
) {
    let mut turn_index = 0_u64;
    while let Some(Command::Prompt {
        prompt,
        result,
        cancellation,
    }) = commands.next().await
    {
        turn_index += 1;
        // Event emission failures are serialization bugs in payloads we build
        // ourselves; they must not take down the driver.
        drop(events.emit_lifecycle(
            crate::events::AgentEventKind::RunStarted,
            || serde_json::json!({ "turn": turn_index }),
        ));
        let outcome = if cancellation.is_cancelled() {
            // A queued turn may be cancelled before the driver reaches it. Do
            // not even construct/poll its executor future: adapters may bind
            // provider or tool side effects on first poll.
            Err(AgentError::Cancelled)
        } else {
            let cancellation_drain_timeout = executor.cancellation_drain_timeout();
            let executor_cancellation = cancellation.clone();
            let execution = executor.execute(prompt, &events, executor_cancellation);
            let cancelled = cancellation.cancelled();
            pin_mut!(execution, cancelled);
            match select(cancelled, execution).await {
                Either::Left(((), execution)) => {
                    // Preserve cancellation as the typed outcome, but give an
                    // executor that observes its capability a bounded chance
                    // to terminate/reap owned children before its future is
                    // dropped. Non-cooperative executors still stop at the
                    // deadline.
                    drain_cancelled_execution(
                        runtime.clone(),
                        cancellation_drain_timeout,
                        execution,
                    )
                    .await;
                    Err(AgentError::Cancelled)
                }
                Either::Right((result, _cancelled)) => {
                    result.map(|final_message| TurnResult { final_message })
                }
            }
        };
        match &outcome {
            Ok(turn) => drop(events.emit_lifecycle(
                crate::events::AgentEventKind::RunCompleted,
                || serde_json::json!({ "turn": turn_index, "final_message": turn.final_message }),
            )),
            Err(error) => {
                drop(events.emit_lifecycle(
                    crate::events::AgentEventKind::RunError,
                    || serde_json::json!({ "turn": turn_index, "error": error.to_string() }),
                ));
                drop(events.emit_lifecycle(
                    crate::events::AgentEventKind::RunFailed,
                    || serde_json::json!({ "turn": turn_index, "error": error.to_string() }),
                ));
            }
        }
        // The caller may have dropped its Turn; that must not stop the driver.
        drop(result.send(outcome));
    }
}

async fn drain_cancelled_execution<R, F>(runtime: R, timeout: Duration, execution: F)
where
    R: AgentRuntime,
    F: Future,
{
    if timeout.is_zero() {
        return;
    }
    let delay = runtime.delay(timeout);
    pin_mut!(execution, delay);
    let _ = select(execution, delay).await;
}

fn new_session_id() -> String {
    // Uniqueness without a uuid dependency: nanosecond wall clock is enough
    // for a default the embedder can always override via the builder.
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_nanos());
    format!("agent-{nanos:x}")
}

#[cfg(test)]
mod tests {
    use std::sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc, Mutex,
    };
    use std::time::Duration;

    use tokio::sync::Notify;

    use super::{
        Agent, AgentError, AgentRuntime, DriverFuture, Prompt, TurnCancellation, TurnExecutor,
    };
    use crate::events::{AgentEventKind, EventSink};

    #[derive(Clone)]
    struct TokioTestRuntime(tokio::runtime::Handle);

    impl AgentRuntime for TokioTestRuntime {
        type Delay = tokio::time::Sleep;

        fn spawn(&self, future: DriverFuture) -> Result<(), AgentError> {
            drop(self.0.spawn(future));
            Ok(())
        }

        fn delay(&self, duration: Duration) -> Self::Delay {
            tokio::time::sleep(duration)
        }
    }

    fn test_runtime() -> TokioTestRuntime {
        TokioTestRuntime(tokio::runtime::Handle::current())
    }

    fn test_agent<E: TurnExecutor>(executor: E) -> (Agent, crate::events::AgentEvents) {
        Agent::new(executor, test_runtime()).unwrap()
    }

    fn test_observed_agent<E: TurnExecutor>(executor: E) -> (Agent, crate::events::AgentEvents) {
        Agent::builder(executor)
            .with_events()
            .build_on(test_runtime())
            .unwrap()
    }

    #[derive(Clone, Default)]
    struct ManualRuntime(Arc<Mutex<Option<DriverFuture>>>);

    impl ManualRuntime {
        fn run(&self) {
            let driver = self.0.lock().unwrap().take().expect("stored driver");
            futures_executor::block_on(driver);
        }
    }

    impl AgentRuntime for ManualRuntime {
        type Delay = std::future::Ready<()>;

        fn spawn(&self, future: DriverFuture) -> Result<(), AgentError> {
            let previous = self.0.lock().unwrap().replace(future);
            assert!(previous.is_none(), "one driver per manual runtime");
            Ok(())
        }

        fn delay(&self, _: Duration) -> Self::Delay {
            std::future::ready(())
        }
    }

    struct Echo;

    impl TurnExecutor for Echo {
        async fn execute(
            &mut self,
            prompt: Prompt,
            events: &EventSink,
            _: TurnCancellation,
        ) -> Result<String, AgentError> {
            events
                .emit_lazy(
                    AgentEventKind::AssistantMessage,
                    || serde_json::json!({ "text": prompt.instruction }),
                )
                .unwrap();
            Ok(format!("echo: {}", prompt.instruction))
        }
    }

    struct Failing;

    impl TurnExecutor for Failing {
        async fn execute(
            &mut self,
            _: Prompt,
            _: &EventSink,
            _: TurnCancellation,
        ) -> Result<String, AgentError> {
            Err(AgentError::Turn("provider exploded".to_owned()))
        }
    }

    /// Records the order in which turns actually execute.
    struct Sequencer(Arc<AtomicU64>);

    impl TurnExecutor for Sequencer {
        async fn execute(
            &mut self,
            prompt: Prompt,
            _: &EventSink,
            _: TurnCancellation,
        ) -> Result<String, AgentError> {
            let position = self.0.fetch_add(1, Ordering::SeqCst);
            Ok(format!("{position}:{}", prompt.instruction))
        }
    }

    #[tokio::test]
    async fn prompt_returns_immediately_and_result_resolves() {
        let (agent, _events) = test_agent(Echo);
        let turn = agent.prompt("hello").await.unwrap();
        assert_eq!(turn.result().await.unwrap().final_message, "echo: hello");
    }

    #[test]
    fn core_driver_runs_without_a_tokio_runtime() {
        let runtime = ManualRuntime::default();
        let (agent, _events) = Agent::new(Echo, runtime.clone()).unwrap();
        let turn = futures_executor::block_on(agent.prompt("portable")).unwrap();
        drop(agent);
        runtime.run();
        assert_eq!(
            futures_executor::block_on(turn.result())
                .unwrap()
                .final_message,
            "echo: portable"
        );
    }

    #[tokio::test]
    async fn empty_prompt_is_rejected_before_enqueue() {
        let (agent, _events) = test_agent(Echo);
        assert!(matches!(
            agent.prompt("").await,
            Err(AgentError::EmptyPrompt)
        ));
    }

    #[tokio::test]
    async fn turns_execute_strictly_in_submission_order() {
        let counter = Arc::new(AtomicU64::new(0));
        let (agent, _events) = test_agent(Sequencer(Arc::clone(&counter)));
        let first = agent.prompt("a").await.unwrap();
        let second = agent.prompt("b").await.unwrap();
        let third = agent.prompt("c").await.unwrap();
        assert_eq!(first.result().await.unwrap().final_message, "0:a");
        assert_eq!(second.result().await.unwrap().final_message, "1:b");
        assert_eq!(third.result().await.unwrap().final_message, "2:c");
    }

    #[tokio::test]
    async fn executor_failure_resolves_the_turn_and_keeps_the_driver_alive() {
        let (agent, _events) = test_agent(Failing);
        let turn = agent.prompt("x").await.unwrap();
        assert!(matches!(turn.result().await, Err(AgentError::Turn(_))));
        // Driver must still accept the next prompt after a failed turn.
        let turn = agent.prompt("y").await.unwrap();
        assert!(matches!(turn.result().await, Err(AgentError::Turn(_))));
    }

    #[tokio::test]
    async fn failed_turn_emits_run_error_before_the_failed_terminal() {
        let (agent, mut events) = test_observed_agent(Failing);
        assert!(agent.prompt("fail").await.unwrap().result().await.is_err());
        let kinds = [
            events.recv().await.unwrap().kind,
            events.recv().await.unwrap().kind,
            events.recv().await.unwrap().kind,
        ];
        assert_eq!(
            kinds,
            [
                AgentEventKind::RunStarted,
                AgentEventKind::RunError,
                AgentEventKind::RunFailed,
            ]
        );
    }

    #[tokio::test]
    async fn dropping_all_handles_stops_the_driver() {
        let (agent, mut events) = test_observed_agent(Echo);
        let clone = agent.clone();
        drop(agent);
        drop(clone);
        // Driver exit drops the sink; the stream must terminate rather than
        // hang.
        while events.recv().await.is_some() {}
    }

    #[tokio::test]
    async fn dropping_the_event_stream_does_not_break_turns() {
        let (agent, events) = test_observed_agent(Echo);
        drop(events);
        let turn = agent.prompt("still works").await.unwrap();
        assert_eq!(
            turn.result().await.unwrap().final_message,
            "echo: still works"
        );
    }

    #[tokio::test]
    async fn dropping_the_turn_handle_does_not_stop_the_driver() {
        let (agent, _events) = test_agent(Echo);
        drop(agent.prompt("abandoned").await.unwrap());
        let turn = agent.prompt("next").await.unwrap();
        assert_eq!(turn.result().await.unwrap().final_message, "echo: next");
    }

    struct FirstTurnBlocks(Arc<AtomicU64>);

    impl TurnExecutor for FirstTurnBlocks {
        async fn execute(
            &mut self,
            prompt: Prompt,
            _: &EventSink,
            cancellation: TurnCancellation,
        ) -> Result<String, AgentError> {
            assert!(!cancellation.is_cancelled());
            if self.0.fetch_add(1, Ordering::SeqCst) == 0 {
                std::future::pending().await
            } else {
                Ok(prompt.instruction)
            }
        }
    }

    struct CleanupAware {
        started: Arc<Notify>,
        cleaned: Arc<AtomicBool>,
    }

    struct SimultaneouslyReady {
        started: Arc<Notify>,
        ready: Arc<AtomicBool>,
        completed: Arc<AtomicBool>,
    }

    impl TurnExecutor for SimultaneouslyReady {
        async fn execute(
            &mut self,
            _: Prompt,
            _: &EventSink,
            _: TurnCancellation,
        ) -> Result<String, AgentError> {
            let started = Arc::clone(&self.started);
            let ready = Arc::clone(&self.ready);
            let completed = Arc::clone(&self.completed);
            std::future::poll_fn(move |_| {
                started.notify_one();
                if ready.load(Ordering::SeqCst) {
                    completed.store(true, Ordering::SeqCst);
                    std::task::Poll::Ready(Ok("completed".to_owned()))
                } else {
                    std::task::Poll::Pending
                }
            })
            .await
        }
    }

    impl TurnExecutor for CleanupAware {
        fn cancellation_drain_timeout(&self) -> Duration {
            Duration::from_millis(100)
        }

        async fn execute(
            &mut self,
            _: Prompt,
            _: &EventSink,
            cancellation: TurnCancellation,
        ) -> Result<String, AgentError> {
            self.started.notify_one();
            cancellation.cancelled().await;
            tokio::time::sleep(Duration::from_millis(10)).await;
            self.cleaned.store(true, Ordering::SeqCst);
            Ok("cleanup result is ignored after cancellation".to_string())
        }
    }

    #[tokio::test]
    async fn cancellation_gives_aware_executor_bounded_cleanup_grace() {
        let started = Arc::new(Notify::new());
        let cleaned = Arc::new(AtomicBool::new(false));
        let (agent, _events) = test_agent(CleanupAware {
            started: Arc::clone(&started),
            cleaned: Arc::clone(&cleaned),
        });
        let turn = agent.prompt("cleanup").await.unwrap();
        started.notified().await;

        assert!(turn.cancel());
        assert!(matches!(turn.result().await, Err(AgentError::Cancelled)));
        assert!(cleaned.load(Ordering::SeqCst));
    }

    #[tokio::test]
    async fn cancellation_wins_when_execution_is_simultaneously_ready() {
        let started = Arc::new(Notify::new());
        let ready = Arc::new(AtomicBool::new(false));
        let completed = Arc::new(AtomicBool::new(false));
        let (agent, _events) = test_agent(SimultaneouslyReady {
            started: Arc::clone(&started),
            ready: Arc::clone(&ready),
            completed: Arc::clone(&completed),
        });
        let turn = agent.prompt("race").await.unwrap();
        started.notified().await;
        ready.store(true, Ordering::SeqCst);
        assert!(turn.cancel());
        assert!(matches!(turn.result().await, Err(AgentError::Cancelled)));
        assert!(
            !completed.load(Ordering::SeqCst),
            "execution must not win a poll where cancellation was already ready"
        );
    }

    #[tokio::test]
    async fn cancellation_stops_active_and_queued_turns_without_polling_queued_work() {
        let calls = Arc::new(AtomicU64::new(0));
        let (agent, _events) = test_agent(FirstTurnBlocks(Arc::clone(&calls)));
        let active = agent.prompt("block").await.unwrap();
        while calls.load(Ordering::SeqCst) == 0 {
            tokio::task::yield_now().await;
        }

        let queued = agent.prompt("never dispatch").await.unwrap();
        assert!(queued.cancel());
        assert!(active.cancel());
        assert!(!active.cancel());
        assert!(active.is_cancelled());
        assert!(matches!(active.result().await, Err(AgentError::Cancelled)));
        assert!(matches!(queued.result().await, Err(AgentError::Cancelled)));
        assert_eq!(calls.load(Ordering::SeqCst), 1);

        let next = agent.prompt("next").await.unwrap();
        assert_eq!(next.result().await.unwrap().final_message, "next");
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn driver_emits_lifecycle_events_around_executor_events() {
        let (agent, mut events) = Agent::builder(Echo)
            .session_id("pinned-session")
            .with_events()
            .build_on(test_runtime())
            .unwrap();
        let turn = agent.prompt("hi").await.unwrap();
        turn.result().await.unwrap();
        let kinds: Vec<AgentEventKind> = [
            events.recv().await.unwrap(),
            events.recv().await.unwrap(),
            events.recv().await.unwrap(),
        ]
        .iter()
        .map(|event| {
            assert_eq!(event.session_id.as_ref(), "pinned-session");
            event.kind
        })
        .collect();
        assert_eq!(
            kinds,
            vec![
                AgentEventKind::RunStarted,
                AgentEventKind::AssistantMessage,
                AgentEventKind::RunCompleted,
            ]
        );
    }

    #[derive(Clone)]
    struct RejectRuntime;

    impl AgentRuntime for RejectRuntime {
        type Delay = std::future::Ready<()>;

        fn spawn(&self, _: DriverFuture) -> Result<(), AgentError> {
            Err(AgentError::RuntimeUnavailable(
                "test adapter refused".into(),
            ))
        }

        fn delay(&self, _: Duration) -> Self::Delay {
            std::future::ready(())
        }
    }

    #[test]
    fn runtime_adapter_startup_failure_is_propagated() {
        assert!(matches!(
            Agent::new(Echo, RejectRuntime),
            Err(AgentError::RuntimeUnavailable(_))
        ));
    }
}

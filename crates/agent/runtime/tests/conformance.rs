use std::{
    collections::VecDeque,
    sync::{Arc, Mutex},
};

use hearth_agent_core::{
    AgentError, AgentEvent, AgentEventKind, EventSink, Prompt, TurnCancellation, TurnExecutor,
    TurnResult,
};
use hearth_agent_runtime::{
    ExecutionId, ExecutionObservation, ExecutionRequest, Executor, ExecutorError, RuntimeSession,
    RuntimeSurface, RuntimeTerminal,
};
use serde_json::json;
use tokio::sync::Notify;

struct Scripted {
    result: Result<&'static str, &'static str>,
}

impl TurnExecutor for Scripted {
    async fn execute(
        &mut self,
        _prompt: Prompt,
        events: &EventSink,
        _cancellation: TurnCancellation,
    ) -> Result<String, AgentError> {
        events
            .emit_lazy(AgentEventKind::ToolCall, || json!({ "call_id": "c1" }))
            .unwrap();
        events
            .emit_lazy(AgentEventKind::ToolResult, || json!({ "call_id": "c1" }))
            .unwrap();
        self.result
            .map(str::to_owned)
            .map_err(|error| AgentError::Turn(error.into()))
    }
}

#[tokio::test]
async fn every_surface_observes_the_same_tool_and_terminal_contract() {
    for surface in [
        RuntimeSurface::Console,
        RuntimeSurface::HeadlessCli,
        RuntimeSurface::Eval,
        RuntimeSurface::MetaHarness,
        RuntimeSurface::NativeWorker,
        RuntimeSurface::ExternalWorker,
        RuntimeSurface::ProtocolAdapter,
    ] {
        let mut runtime = RuntimeSession::new(
            surface,
            format!("surface-{surface:?}"),
            Scripted { result: Ok("done") },
        )
        .unwrap();
        let kinds = Arc::new(Mutex::new(Vec::new()));
        let observed = Arc::clone(&kinds);
        let terminal = runtime
            .run_turn("work", move |event| {
                observed.lock().unwrap().push(event.kind);
                Ok(())
            })
            .await
            .unwrap();
        assert!(terminal.is_success());
        assert_eq!(
            *kinds.lock().unwrap(),
            [
                AgentEventKind::RunStarted,
                AgentEventKind::ToolCall,
                AgentEventKind::ToolResult,
                AgentEventKind::RunCompleted,
            ]
        );
    }
}

#[tokio::test]
async fn real_runtime_turn_populates_advisory_diagnostics_and_projection() {
    let mut runtime = RuntimeSession::new(
        RuntimeSurface::HeadlessCli,
        "diagnostic-real-turn",
        Scripted { result: Ok("done") },
    )
    .unwrap();

    let terminal = runtime.run_turn("work", |_| Ok(())).await.unwrap();
    assert!(terminal.is_success());

    let reports = runtime.last_invariant_reports();
    assert_eq!(
        reports.len(),
        hearth_agent_runtime::runtime_invariants().len()
    );
    assert!(reports
        .iter()
        .all(|report| report.status != hearth_agent_runtime::InvariantStatus::Fail));
    assert!(reports
        .iter()
        .any(|report| { report.status == hearth_agent_runtime::InvariantStatus::NotApplicable }));

    let projection = runtime.last_projection().expect("real turn projection");
    assert_eq!(projection.projection_id, "run_summary");
    assert_eq!(projection.state_version, 1);
    assert!(projection.watermark > 0);
    assert_eq!(projection.view["tool_calls"], 1);
    assert_eq!(projection.view["tool_results"], 1);
    assert_eq!(projection.view["terminal"], "run.completed");
}

#[tokio::test]
async fn pending_handoff_is_failure_not_success() {
    let mut runtime = RuntimeSession::new(
        RuntimeSurface::ExternalWorker,
        "pending",
        Scripted {
            result: Err("pending handoff"),
        },
    )
    .unwrap();
    let terminal = runtime.run_turn("work", |_| Ok(())).await.unwrap();
    assert!(matches!(
        terminal,
        RuntimeTerminal::Failed(AgentError::Turn(message)) if message == "pending handoff"
    ));
}

#[tokio::test]
async fn observer_failure_cancels_and_drains_before_session_reuse() {
    let mut runtime = RuntimeSession::new(
        RuntimeSurface::HeadlessCli,
        "observer-failure",
        Scripted { result: Ok("done") },
    )
    .unwrap();
    let error = runtime
        .run_turn("first", |_| anyhow::bail!("writer closed"))
        .await
        .unwrap_err();
    assert!(matches!(
        error,
        hearth_agent_runtime::RuntimeError::Observer(_)
    ));

    let kinds = Arc::new(Mutex::new(Vec::new()));
    let observed = Arc::clone(&kinds);
    let terminal = runtime
        .run_turn("second", move |event| {
            observed.lock().unwrap().push(event.kind);
            Ok(())
        })
        .await
        .unwrap();
    assert!(terminal.is_success());
    assert_eq!(
        kinds.lock().unwrap().first(),
        Some(&AgentEventKind::RunStarted)
    );
    assert_eq!(
        kinds.lock().unwrap().last(),
        Some(&AgentEventKind::RunCompleted)
    );
}

struct Blocking(Arc<Notify>);

impl TurnExecutor for Blocking {
    async fn execute(
        &mut self,
        _prompt: Prompt,
        _events: &EventSink,
        cancellation: TurnCancellation,
    ) -> Result<String, AgentError> {
        self.0.notify_one();
        cancellation.cancelled().await;
        Err(AgentError::Cancelled)
    }
}

#[tokio::test]
async fn cancellation_still_observes_one_failed_terminal() {
    let started = Arc::new(Notify::new());
    let mut runtime = RuntimeSession::new(
        RuntimeSurface::Console,
        "cancel",
        Blocking(Arc::clone(&started)),
    )
    .unwrap();
    let cancel = async move { started.notified().await };
    let kinds = Arc::new(Mutex::new(Vec::new()));
    let observed = Arc::clone(&kinds);
    let terminal = runtime
        .run_turn_with_cancel(
            "work",
            move |event| {
                observed.lock().unwrap().push(event.kind);
                Ok(())
            },
            cancel,
        )
        .await
        .unwrap();
    assert!(matches!(
        terminal,
        RuntimeTerminal::Failed(AgentError::Cancelled)
    ));
    assert_eq!(
        kinds
            .lock()
            .unwrap()
            .iter()
            .filter(|kind| kind.is_terminal())
            .count(),
        1
    );
}

/// Signals when the turn it runs stops: the driver drops a cancelled turn's
/// execution future, so the drop itself is the evidence of cancellation.
struct CancelObserving {
    started: Arc<Notify>,
    cancelled: Arc<Notify>,
}

struct NotifyOnDrop(Arc<Notify>);

impl Drop for NotifyOnDrop {
    fn drop(&mut self) {
        self.0.notify_one();
    }
}

impl TurnExecutor for CancelObserving {
    async fn execute(
        &mut self,
        prompt: Prompt,
        _events: &EventSink,
        _cancellation: TurnCancellation,
    ) -> Result<String, AgentError> {
        if prompt.instruction == "next" {
            return Ok("next complete".to_owned());
        }
        let _stopped = NotifyOnDrop(Arc::clone(&self.cancelled));
        self.started.notify_one();
        std::future::pending::<()>().await;
        Ok("unreachable".to_owned())
    }
}

#[tokio::test]
async fn dropping_the_awaiting_future_cancels_the_in_flight_turn() {
    let started = Arc::new(Notify::new());
    let cancelled = Arc::new(Notify::new());
    let mut runtime = RuntimeSession::new(
        RuntimeSurface::Console,
        "abandoned",
        CancelObserving {
            started: Arc::clone(&started),
            cancelled: Arc::clone(&cancelled),
        },
    )
    .unwrap();
    {
        // The caller (an HTTP handler, say) goes away while the turn runs:
        // its future is dropped and no cancel future ever fires.
        let turn = runtime.run_turn_with_cancel("work", |_| Ok(()), std::future::pending());
        tokio::select! {
            _ = turn => panic!("a never-cancelled turn must not finish on its own"),
            () = started.notified() => {}
        }
    }
    tokio::time::timeout(std::time::Duration::from_secs(5), cancelled.notified())
        .await
        .expect("an abandoned turn must be cancelled, not left running unobserved");
}

#[tokio::test]
async fn reusing_a_session_settles_an_abandoned_turn() {
    let started = Arc::new(Notify::new());
    let cancelled = Arc::new(Notify::new());
    let mut runtime = RuntimeSession::new(
        RuntimeSurface::Console,
        "reused-after-abandonment",
        CancelObserving {
            started: Arc::clone(&started),
            cancelled: Arc::clone(&cancelled),
        },
    )
    .unwrap();
    {
        let turn = runtime.run_turn("work", |_| Ok(()));
        tokio::select! {
            _ = turn => panic!("first turn must wait until abandoned"),
            () = started.notified() => {}
        }
    }
    let mut kinds = Vec::new();
    let terminal = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        runtime.run_turn("next", |event| {
            kinds.push(event.kind);
            Ok(())
        }),
    )
    .await
    .expect("the abandoned execution must settle before the next turn")
    .expect("an abandoned convenience turn must not leave the session busy");
    assert!(
        matches!(terminal, RuntimeTerminal::Completed(result) if result.final_message == "next complete")
    );
    assert_eq!(
        kinds,
        [AgentEventKind::RunStarted, AgentEventKind::RunCompleted],
        "the next observer must receive only the new turn's events"
    );
    cancelled.notified().await;
}

#[tokio::test]
async fn dropping_the_session_mid_turn_cancels_the_in_flight_turn() {
    let started = Arc::new(Notify::new());
    let cancelled = Arc::new(Notify::new());
    let mut runtime = RuntimeSession::new(
        RuntimeSurface::Console,
        "dropped-session",
        CancelObserving {
            started: Arc::clone(&started),
            cancelled: Arc::clone(&cancelled),
        },
    )
    .unwrap();
    let execution = Executor::submit(&mut runtime, ExecutionRequest::from("work".to_owned()))
        .await
        .unwrap();
    let _ = execution;
    started.notified().await;
    drop(runtime);
    tokio::time::timeout(std::time::Duration::from_secs(5), cancelled.notified())
        .await
        .expect("a session dropped mid-turn must cancel that turn");
}

/// A deliberately small fake for the lifecycle seam. It has no provider,
/// product, or persistence dependencies; its only job is to make the same
/// event/terminal contract executable without a Tokio driver.
struct MemoryExecutor {
    next_id: u64,
    active: Option<ExecutionId>,
    runs: Vec<MemoryRun>,
}

struct MemoryRun {
    id: ExecutionId,
    events: VecDeque<AgentEvent>,
    terminal: Option<AgentEventKind>,
    result: Option<Result<TurnResult, AgentError>>,
    cancelled: bool,
    paused: bool,
}

impl MemoryExecutor {
    fn new() -> Self {
        Self {
            next_id: 1,
            active: None,
            runs: Vec::new(),
        }
    }

    fn run_mut(&mut self, id: ExecutionId) -> Result<&mut MemoryRun, ExecutorError> {
        self.runs
            .iter_mut()
            .find(|run| run.id == id)
            .ok_or(ExecutorError::UnknownExecution(id))
    }

    fn event(seq: u64, kind: AgentEventKind) -> AgentEvent {
        AgentEvent {
            protocol_version: 1,
            session_id: Arc::from("memory-executor"),
            seq,
            kind,
            payload: serde_json::value::to_raw_value(&json!({ "source": "memory" })).unwrap(),
        }
    }

    fn submit_now(&mut self, request: ExecutionRequest) -> Result<ExecutionId, ExecutorError> {
        if let Some(active) = self.active {
            return Err(ExecutorError::Busy { execution: active });
        }
        if request.prompt.instruction.is_empty() {
            return Err(ExecutorError::NotAccepted(AgentError::EmptyPrompt));
        }
        let id = ExecutionId::new(self.next_id);
        self.next_id += 1;
        let pending = request.prompt.instruction == "pending";
        let result = if pending {
            Err(AgentError::Turn("pending handoff".to_owned()))
        } else {
            Ok(TurnResult::new("done"))
        };
        let terminal = if pending {
            AgentEventKind::RunFailed
        } else {
            AgentEventKind::RunCompleted
        };
        let mut events = VecDeque::from([
            Self::event(1, AgentEventKind::RunStarted),
            Self::event(2, AgentEventKind::ToolCall),
            Self::event(3, AgentEventKind::ToolResult),
        ]);
        if pending {
            events.push_back(Self::event(4, AgentEventKind::RunError));
        }
        events.push_back(Self::event(4 + u64::from(pending), terminal));
        self.runs.push(MemoryRun {
            id,
            events,
            terminal: None,
            result: Some(result),
            cancelled: false,
            paused: false,
        });
        self.active = Some(id);
        Ok(id)
    }
}

impl Executor for MemoryExecutor {
    fn submit(
        &mut self,
        request: ExecutionRequest,
    ) -> hearth_agent_runtime::ExecutorFuture<'_, Result<ExecutionId, ExecutorError>> {
        let result = self.submit_now(request);
        Box::pin(async move { result })
    }

    fn observe(
        &mut self,
        execution: ExecutionId,
    ) -> hearth_agent_runtime::ExecutorFuture<'_, Result<ExecutionObservation, ExecutorError>> {
        let result = (|| {
            let run = self.run_mut(execution)?;
            if run.terminal.is_some() {
                return Ok(ExecutionObservation::Complete);
            }
            let event = run
                .events
                .pop_front()
                .ok_or(ExecutorError::MissingTerminal {
                    execution,
                    last_seq: 0,
                })?;
            if event.kind.is_terminal() {
                run.terminal = Some(event.kind);
            }
            Ok(ExecutionObservation::Event(event))
        })();
        Box::pin(async move { result })
    }

    fn pause(&mut self, execution: ExecutionId) -> Result<bool, ExecutorError> {
        let run = self.run_mut(execution)?;
        if run.cancelled || run.paused {
            return Ok(false);
        }
        run.paused = true;
        Ok(true)
    }

    fn resume(&mut self, execution: ExecutionId) -> Result<bool, ExecutorError> {
        let run = self.run_mut(execution)?;
        let was_paused = run.paused;
        run.paused = false;
        Ok(was_paused)
    }

    fn cancel(&mut self, execution: ExecutionId) -> Result<bool, ExecutorError> {
        let run = self.run_mut(execution)?;
        if run.cancelled {
            return Ok(false);
        }
        run.cancelled = true;
        run.events.retain(|event| !event.kind.is_terminal());
        let next_seq = run.events.back().map_or(1, |event| event.seq + 1);
        run.events
            .push_back(Self::event(next_seq, AgentEventKind::RunError));
        run.events
            .push_back(Self::event(next_seq + 1, AgentEventKind::RunFailed));
        run.result = Some(Err(AgentError::Cancelled));
        Ok(true)
    }

    fn terminal_result(
        &mut self,
        execution: ExecutionId,
    ) -> hearth_agent_runtime::ExecutorFuture<'_, Result<RuntimeTerminal, ExecutorError>> {
        let result = (|| {
            let run = self.run_mut(execution)?;
            let terminal = run
                .terminal
                .ok_or(ExecutorError::NotTerminal { execution })?;
            let typed = run
                .result
                .take()
                .expect("memory execution has one terminal result");
            self.active = None;
            match (terminal, typed) {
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
        })();
        Box::pin(async move { result })
    }
}

async fn collect_via_seam<E: Executor>(
    executor: &mut E,
    request: impl Into<ExecutionRequest>,
) -> (Vec<AgentEventKind>, RuntimeTerminal) {
    let execution = executor.submit(request.into()).await.unwrap();
    let mut kinds = Vec::new();
    loop {
        match executor.observe(execution).await.unwrap() {
            ExecutionObservation::Event(event) => {
                let terminal = event.kind.is_terminal();
                kinds.push(event.kind);
                if terminal {
                    break;
                }
            }
            ExecutionObservation::Complete => panic!("terminal event was not returned"),
        }
    }
    let terminal = executor.terminal_result(execution).await.unwrap();
    (kinds, terminal)
}

#[tokio::test]
async fn executor_seam_conformance_matches_in_process_and_memory_paths() {
    let mut real = RuntimeSession::new(
        RuntimeSurface::HeadlessCli,
        "seam-real",
        Scripted { result: Ok("done") },
    )
    .unwrap();
    let mut fake = MemoryExecutor::new();

    let (real_kinds, real_terminal) = collect_via_seam(&mut real, "work").await;
    let (fake_kinds, fake_terminal) = collect_via_seam(&mut fake, "work").await;
    let expected = vec![
        AgentEventKind::RunStarted,
        AgentEventKind::ToolCall,
        AgentEventKind::ToolResult,
        AgentEventKind::RunCompleted,
    ];
    assert_eq!(real_kinds, expected);
    assert_eq!(fake_kinds, expected);
    assert!(real_terminal.is_success());
    assert!(fake_terminal.is_success());
}

#[tokio::test]
async fn executor_seam_keeps_pending_handoff_out_of_success() {
    let mut real = RuntimeSession::new(
        RuntimeSurface::ExternalWorker,
        "seam-pending-real",
        Scripted {
            result: Err("pending handoff"),
        },
    )
    .unwrap();
    let mut fake = MemoryExecutor::new();
    let (_, real_terminal) = collect_via_seam(&mut real, "pending").await;
    let (_, fake_terminal) = collect_via_seam(&mut fake, "pending").await;
    assert!(matches!(real_terminal, RuntimeTerminal::Failed(_)));
    assert!(matches!(fake_terminal, RuntimeTerminal::Failed(_)));
}

#[tokio::test]
async fn executor_seam_cancel_is_idempotent_and_terminal() {
    let started = Arc::new(Notify::new());
    let mut real = RuntimeSession::new(
        RuntimeSurface::Console,
        "seam-cancel-real",
        Blocking(Arc::clone(&started)),
    )
    .unwrap();
    let execution = real.submit(ExecutionRequest::from("work")).await.unwrap();
    started.notified().await;
    assert!(real.cancel(execution).unwrap());
    assert!(!real.cancel(execution).unwrap());
    assert!(
        matches!(
            real.submit(ExecutionRequest::from("next")).await,
            Err(ExecutorError::Busy { execution: busy }) if busy == execution
        ),
        "a low-level cancelled execution still owns its result"
    );
    let (_, terminal) = collect_observed_after_submit(&mut real, execution).await;
    assert!(matches!(
        terminal,
        RuntimeTerminal::Failed(AgentError::Cancelled)
    ));

    let mut fake = MemoryExecutor::new();
    let execution = fake.submit(ExecutionRequest::from("work")).await.unwrap();
    assert!(fake.cancel(execution).unwrap());
    assert!(!fake.cancel(execution).unwrap());
    let (_, terminal) = collect_observed_after_submit(&mut fake, execution).await;
    assert!(matches!(
        terminal,
        RuntimeTerminal::Failed(AgentError::Cancelled)
    ));
}

async fn collect_observed_after_submit<E: Executor>(
    executor: &mut E,
    execution: ExecutionId,
) -> (Vec<AgentEventKind>, RuntimeTerminal) {
    let mut kinds = Vec::new();
    loop {
        match executor.poll(execution).await.unwrap() {
            ExecutionObservation::Event(event) => {
                let terminal = event.kind.is_terminal();
                kinds.push(event.kind);
                if terminal {
                    break;
                }
            }
            ExecutionObservation::Complete => panic!("terminal event was not returned"),
        }
    }
    (kinds, executor.terminal_result(execution).await.unwrap())
}

struct GatedCancellation {
    started: Arc<Notify>,
    cleanup_started: Arc<Notify>,
    release_cleanup: Arc<Notify>,
}

impl TurnExecutor for GatedCancellation {
    async fn execute(
        &mut self,
        prompt: Prompt,
        _events: &EventSink,
        cancellation: TurnCancellation,
    ) -> Result<String, AgentError> {
        if prompt.instruction == "next" {
            return Ok("next complete".to_owned());
        }
        self.started.notify_one();
        cancellation.cancelled().await;
        self.cleanup_started.notify_one();
        self.release_cleanup.notified().await;
        Err(AgentError::Cancelled)
    }

    fn cancellation_drain_timeout(&self) -> std::time::Duration {
        std::time::Duration::from_secs(5)
    }
}

#[tokio::test]
async fn interrupted_abandoned_turn_settlement_can_be_retried() {
    let started = Arc::new(Notify::new());
    let cleanup_started = Arc::new(Notify::new());
    let release_cleanup = Arc::new(Notify::new());
    let mut runtime = RuntimeSession::new(
        RuntimeSurface::Console,
        "interrupted-settlement",
        GatedCancellation {
            started: Arc::clone(&started),
            cleanup_started: Arc::clone(&cleanup_started),
            release_cleanup: Arc::clone(&release_cleanup),
        },
    )
    .unwrap();
    {
        let first = runtime.run_turn("work", |_| Ok(()));
        tokio::select! {
            _ = first => panic!("first turn must wait until abandoned"),
            () = started.notified() => {}
        }
    }
    {
        let recovering = runtime.run_turn("next", |_| Ok(()));
        tokio::select! {
            biased;
            result = recovering => panic!("reuse must wait for cancellation cleanup, got {result:?}"),
            () = cleanup_started.notified() => {}
        }
    }
    release_cleanup.notify_one();
    let terminal = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        runtime.run_turn("next", |_| Ok(())),
    )
    .await
    .expect("retry must settle the abandoned turn")
    .expect("dropping settlement must not leave the session busy");
    assert!(
        matches!(terminal, RuntimeTerminal::Completed(result) if result.final_message == "next complete")
    );
}

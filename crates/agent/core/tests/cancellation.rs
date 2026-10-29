use std::future::{ready, Ready};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_channel::oneshot;
use futures_executor::block_on;
use futures_util::FutureExt;
use hearth_agent_core::{
    Agent, AgentError, AgentRuntime, DriverFuture, EventSink, Prompt, TurnCancellation,
    TurnExecutor,
};

#[test]
fn resume_does_not_complete_cancellation_wait() {
    let cancellation = TurnCancellation::new();
    let mut cancelled = Box::pin(cancellation.cancelled());
    assert!(cancelled.as_mut().now_or_never().is_none());

    assert!(cancellation.pause());
    assert!(cancellation.resume());
    assert!(
        cancelled.as_mut().now_or_never().is_none(),
        "resuming a paused turn must not signal cancellation"
    );

    assert!(cancellation.cancel());
    assert!(cancelled.as_mut().now_or_never().is_some());
}

/// A deterministic scheduler: the test owns and polls the real driver to
/// completion, without background tasks or timing-dependent sleeps.
#[derive(Clone, Default)]
struct ManualRuntime(Arc<Mutex<Option<DriverFuture>>>);

impl ManualRuntime {
    fn take_driver(&self) -> DriverFuture {
        self.0.lock().unwrap().take().expect("spawned driver")
    }
}

impl AgentRuntime for ManualRuntime {
    type Delay = Ready<()>;

    fn spawn(&self, future: DriverFuture) -> Result<(), AgentError> {
        assert!(self.0.lock().unwrap().replace(future).is_none());
        Ok(())
    }

    fn delay(&self, _: Duration) -> Self::Delay {
        ready(())
    }
}

/// A provider boundary held open until the test delivers its response.
struct GatedExecutor {
    started: Option<oneshot::Sender<()>>,
    response: Option<oneshot::Receiver<String>>,
}

impl TurnExecutor for GatedExecutor {
    async fn execute(
        &mut self,
        _: Prompt,
        _: &EventSink,
        _: TurnCancellation,
    ) -> Result<String, AgentError> {
        let response = self.response.take().expect("one turn per provider");
        self.started.take().unwrap().send(()).unwrap();
        response
            .await
            .map_err(|_| AgentError::Turn("provider response abandoned".into()))
    }
}

#[test]
fn resumed_agent_turn_keeps_its_live_provider_and_completes() {
    let runtime = ManualRuntime::default();
    let (started_tx, started_rx) = oneshot::channel();
    let (response_tx, response_rx) = oneshot::channel();
    let (agent, _events) = Agent::new(
        GatedExecutor {
            started: Some(started_tx),
            response: Some(response_rx),
        },
        runtime.clone(),
    )
    .unwrap();
    let mut driver = runtime.take_driver();
    let mut turn = block_on(agent.prompt("wait for provider")).unwrap();
    assert!(driver.as_mut().now_or_never().is_none());
    assert!(matches!(started_rx.now_or_never(), Some(Ok(()))));

    assert!(turn.pause());
    assert!(turn.resume());
    assert!(driver.as_mut().now_or_never().is_none());
    assert!(
        turn.wait().now_or_never().is_none(),
        "resume must leave the live turn pending, not settle it as cancelled"
    );
    response_tx
        .send("provider completed".into())
        .expect("resume must not drop the live provider response");
    assert!(driver.as_mut().now_or_never().is_none());
    let result = turn.result().now_or_never().expect("settled turn").unwrap();
    assert_eq!(result.final_message, "provider completed");

    drop(agent);
    assert!(driver.as_mut().now_or_never().is_some(), "driver joined");
}

#[test]
fn explicit_cancel_still_stops_a_resumed_agent_turn() {
    let runtime = ManualRuntime::default();
    let (started_tx, started_rx) = oneshot::channel();
    let (response_tx, response_rx) = oneshot::channel();
    let (agent, _events) = Agent::new(
        GatedExecutor {
            started: Some(started_tx),
            response: Some(response_rx),
        },
        runtime.clone(),
    )
    .unwrap();
    let mut driver = runtime.take_driver();
    let turn = block_on(agent.prompt("cancel after resume")).unwrap();
    assert!(driver.as_mut().now_or_never().is_none());
    assert!(matches!(started_rx.now_or_never(), Some(Ok(()))));

    assert!(turn.pause());
    assert!(turn.resume());
    assert!(driver.as_mut().now_or_never().is_none());
    assert!(turn.cancel());
    assert!(!turn.cancel(), "cancellation requests are idempotent");
    assert!(driver.as_mut().now_or_never().is_none());
    assert!(matches!(
        turn.result().now_or_never(),
        Some(Err(AgentError::Cancelled))
    ));
    assert!(
        response_tx.send("too late".into()).is_err(),
        "explicit cancellation must drop the in-flight provider wait"
    );

    drop(agent);
    assert!(driver.as_mut().now_or_never().is_some(), "driver joined");
}

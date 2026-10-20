//! Keyless replay provider for recorded model-call responses.
//!
//! Replay is deliberately a base `Service<ProviderAttempt>` implementation,
//! so the real `ProviderTurnExecutor` and `hearth-agent-core` lifecycle run
//! unchanged. A recording contains one response per model dispatch (not one
//! response per retry attempt); retries consume the same response slot only
//! after an explicit fault override says the attempt failed.

use std::collections::VecDeque;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};

use hearth_agent_core::AgentEventKind;
use serde::{Deserialize, Serialize};
use tower::Service;

use crate::{ChatResponse, ProviderAttempt, TransportError};

/// A serializable recording of one model-call response.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct ReplayResponse {
    pub response: Option<ReplayChatResponse>,
}

/// JSON-safe counterpart of [`ChatResponse`].
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct ReplayChatResponse {
    pub message: String,
    #[serde(default)]
    pub tool_calls: Vec<crate::ProviderToolCall>,
    #[serde(default)]
    pub total_tokens: Option<u64>,
    #[serde(default)]
    pub reasoning: Vec<crate::ReasoningItem>,
    #[serde(default, skip_serializing_if = "crate::TokenUsage::is_empty")]
    pub usage: crate::TokenUsage,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub output_truncated: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_stop: Option<crate::OutputStop>,
}

impl From<ReplayChatResponse> for ChatResponse {
    fn from(value: ReplayChatResponse) -> Self {
        Self {
            message: value.message,
            tool_calls: value.tool_calls,
            total_tokens: value.total_tokens,
            provider_usage: None,
            time_to_first_token_ms: None,
            reasoning: value.reasoning,
            usage: value.usage,
            output_truncated: value.output_truncated,
            output_stop: value.output_stop,
        }
    }
}

impl From<ChatResponse> for ReplayChatResponse {
    /// Captures the replayable part of a live response. Provider-reported
    /// usage and latency are observations of the original call, not inputs a
    /// replay can reproduce, so they are dropped.
    fn from(value: ChatResponse) -> Self {
        Self {
            message: value.message,
            tool_calls: value.tool_calls,
            total_tokens: value.total_tokens,
            reasoning: value.reasoning,
            usage: value.usage,
            output_truncated: value.output_truncated,
            output_stop: value.output_stop,
        }
    }
}

/// Explicit fault override for one replayed provider call.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ReplayFault {
    Hang,
    Cancelled,
    NotDispatched { message: String },
    ProviderFailure { message: String, permanent: bool },
    Ambiguous { message: String },
}

impl ReplayFault {
    fn as_error(&self) -> Option<TransportError> {
        match self {
            Self::Hang | Self::Cancelled => None,
            Self::NotDispatched { message } => Some(TransportError::not_dispatched(message)),
            Self::ProviderFailure { message, permanent } => {
                Some(TransportError::provider_rejected(message, *permanent))
            }
            Self::Ambiguous { message } => Some(TransportError::ambiguous(message)),
        }
    }
}

/// One response slot plus optional deterministic fault behavior.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct ReplayFrame {
    pub response: Option<ReplayChatResponse>,
    #[serde(default)]
    pub fault: Option<ReplayFault>,
}

/// Versioned sidecar containing deterministic fault overrides for a replay
/// recording. Overrides are kept separate from the captured AgentEvent JSONL
/// so one immutable recording can exercise success, retry, cancellation, and
/// provider-failure paths without rewriting evidence.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct ReplayOverrides {
    pub schema: String,
    pub overrides: Vec<ReplayOverride>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct ReplayOverride {
    /// Zero-based recorded model-call/frame index.
    pub frame: usize,
    pub fault: ReplayFault,
}

impl ReplayOverrides {
    pub fn validate_for(&self, recording: &ReplayRecording) -> Result<(), ReplayError> {
        if self.schema != "hsm.agent.replay.overrides.v1" {
            return Err(ReplayError::Invalid(format!(
                "unsupported replay override schema {:?}",
                self.schema
            )));
        }
        let mut seen = std::collections::BTreeSet::new();
        for item in &self.overrides {
            if item.frame >= recording.frames.len() {
                return Err(ReplayError::Invalid(format!(
                    "replay override frame {} is outside recording with {} frame(s)",
                    item.frame,
                    recording.frames.len()
                )));
            }
            if !seen.insert(item.frame) {
                return Err(ReplayError::Invalid(format!(
                    "replay frame {} has more than one fault override",
                    item.frame
                )));
            }
        }
        Ok(())
    }
}

/// A complete keyless recording. `expected_calls` is mandatory evidence that
/// the fixture was authored for a known model-call count.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct ReplayRecording {
    pub schema: String,
    pub session_id: String,
    pub expected_calls: usize,
    pub frames: Vec<ReplayFrame>,
}

impl ReplayRecording {
    /// Validates the recording before booting a runtime over it.
    pub fn validate(&self) -> Result<(), ReplayError> {
        if self.schema != "hsm.agent.replay.v1" {
            return Err(ReplayError::Invalid(format!(
                "unsupported replay schema {:?}",
                self.schema
            )));
        }
        if self.session_id.trim().is_empty() {
            return Err(ReplayError::Invalid("session_id must not be empty".into()));
        }
        if self.expected_calls != self.frames.len() {
            return Err(ReplayError::Invalid(format!(
                "expected_calls {} does not match {} frames",
                self.expected_calls,
                self.frames.len()
            )));
        }
        for (index, frame) in self.frames.iter().enumerate() {
            if frame.response.is_none() && frame.fault.is_none() {
                return Err(ReplayError::Invalid(format!(
                    "frame {index} has neither response nor fault"
                )));
            }
        }
        Ok(())
    }

    /// Build a replay fixture from recorded `AgentEvent` JSONL. The canonical
    /// transport emits the complete response in each `model.call.completed`
    /// payload; non-model events remain provenance and do not become frames.
    pub fn from_jsonl(input: &str) -> Result<Self, ReplayError> {
        let mut session_id: Option<String> = None;
        let mut frames = Vec::new();
        for (line_number, line) in input.lines().enumerate() {
            if line.trim().is_empty() {
                continue;
            }
            let event: hearth_agent_core::AgentEvent =
                serde_json::from_str(line).map_err(|error| {
                    ReplayError::Invalid(format!(
                        "JSONL line {} is not an AgentEvent: {error}",
                        line_number + 1
                    ))
                })?;
            let event_session = event.session_id.to_string();
            if session_id
                .as_ref()
                .is_some_and(|existing| existing != &event_session)
            {
                let existing = session_id.as_deref().expect("session ID checked above");
                return Err(ReplayError::Invalid(format!(
                    "JSONL contains multiple sessions: {existing:?} and {event_session:?}"
                )));
            }
            session_id.get_or_insert(event_session);
            if event.kind != AgentEventKind::ModelCallCompleted {
                continue;
            }
            let payload: serde_json::Value =
                serde_json::from_str(event.payload.get()).map_err(|error| {
                    ReplayError::Invalid(format!("model completion payload is invalid: {error}"))
                })?;
            let response = payload.get("response").cloned().ok_or_else(|| {
                ReplayError::Invalid(format!(
                    "model.call.completed seq {} lacks response; regenerate the recording with response capture enabled",
                    event.seq
                ))
            })?;
            let response: ReplayChatResponse =
                serde_json::from_value(response).map_err(|error| {
                    ReplayError::Invalid(format!(
                        "model completion response at seq {} is invalid: {error}",
                        event.seq
                    ))
                })?;
            frames.push(ReplayFrame {
                response: Some(response),
                fault: None,
            });
        }
        let session_id =
            session_id.ok_or_else(|| ReplayError::Invalid("JSONL contains no events".into()))?;
        let recording = Self {
            schema: "hsm.agent.replay.v1".into(),
            session_id,
            expected_calls: frames.len(),
            frames,
        };
        recording.validate()?;
        Ok(recording)
    }

    /// Serializes the recording as `AgentEvent` JSONL, one
    /// `model.call.completed` event per frame, so that
    /// [`Self::from_jsonl`] (and `hsm_agent --replay-jsonl`) accepts it.
    /// A fault-only frame has no response to record and is refused: faults
    /// belong in the override sidecar, never in the evidence stream.
    pub fn to_jsonl(&self) -> Result<String, ReplayError> {
        self.validate()?;
        let mut out = String::new();
        for (index, frame) in self.frames.iter().enumerate() {
            let response = frame.response.as_ref().ok_or_else(|| {
                ReplayError::Invalid(format!(
                    "frame {index} has no response and cannot be written as AgentEvent JSONL"
                ))
            })?;
            let event = serde_json::json!({
                "protocol_version": 1,
                "session_id": self.session_id,
                "seq": index as u64 + 1,
                "type": "model.call.completed",
                "payload": { "response": response },
            });
            out.push_str(&event.to_string());
            out.push('\n');
        }
        Ok(out)
    }

    /// Applies a validated sidecar without changing the captured responses or
    /// expected call count.
    pub fn apply_overrides(&mut self, overrides: &ReplayOverrides) -> Result<(), ReplayError> {
        overrides.validate_for(self)?;
        for item in &overrides.overrides {
            self.frames[item.frame].fault = Some(item.fault.clone());
        }
        self.validate()
    }
}

/// Errors surfaced by the replay service itself.
#[derive(Clone, Debug, thiserror::Error)]
pub enum ReplayError {
    #[error("invalid replay recording: {0}")]
    Invalid(String),
    #[error("replay consumed {consumed} calls but expected {expected}")]
    UnderConsumed { consumed: usize, expected: usize },
    #[error("replay received {attempts} more calls than expected ({expected})")]
    OverConsumed { expected: usize, attempts: usize },
}

/// Provider service backed by a recording. Clone shares consumption state so
/// the Tower stack and test harness can inspect the same counters.
#[derive(Clone)]
pub struct ReplayProvider {
    session_id: Arc<str>,
    state: Arc<Mutex<ReplayState>>,
    expected_calls: usize,
}

#[derive(Default)]
struct ReplayState {
    frames: VecDeque<ReplayFrame>,
    /// A transient fault is a sidecar override for the first attempt of the
    /// current recorded model call. Retries must see the same response slot,
    /// not consume the next recorded model call.
    fault_used: bool,
    consumed: usize,
    over_consumed: usize,
}

impl ReplayProvider {
    pub fn new(recording: ReplayRecording) -> Result<Self, ReplayError> {
        recording.validate()?;
        Ok(Self {
            session_id: recording.session_id.into(),
            state: Arc::new(Mutex::new(ReplayState {
                frames: recording.frames.into(),
                ..ReplayState::default()
            })),
            expected_calls: recording.expected_calls,
        })
    }

    #[must_use]
    pub fn consumed_calls(&self) -> usize {
        self.state.lock().expect("replay state lock").consumed
    }

    #[must_use]
    pub fn over_consumed_calls(&self) -> usize {
        self.state.lock().expect("replay state lock").over_consumed
    }

    #[must_use]
    pub fn expected_calls(&self) -> usize {
        self.expected_calls
    }

    /// Teardown assertion: a replay fixture is valid only when every model
    /// call was consumed exactly once.
    pub fn finish(&self) -> Result<(), ReplayError> {
        let state = self.state.lock().expect("replay state lock");
        if state.over_consumed > 0 {
            return Err(ReplayError::OverConsumed {
                expected: self.expected_calls,
                attempts: state.over_consumed,
            });
        }
        if state.consumed == self.expected_calls {
            Ok(())
        } else {
            Err(ReplayError::UnderConsumed {
                consumed: state.consumed,
                expected: self.expected_calls,
            })
        }
    }
}

impl Service<ProviderAttempt> for ReplayProvider {
    type Response = ChatResponse;
    type Error = TransportError;
    type Future = Pin<Box<dyn Future<Output = Result<ChatResponse, TransportError>> + Send>>;

    fn poll_ready(&mut self, _: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        Poll::Ready(Ok(()))
    }

    fn call(&mut self, attempt: ProviderAttempt) -> Self::Future {
        let mut state = self.state.lock().expect("replay state lock");
        let Some(frame) = state.frames.front().cloned() else {
            state.over_consumed += 1;
            let attempts = state.over_consumed;
            return Box::pin(std::future::ready(Err(TransportError::provider_rejected(
                format!(
                    "replay exhausted for session {} after {attempts} over-consumed call(s)",
                    self.session_id
                ),
                true,
            ))));
        };
        let fault = (!state.fault_used).then(|| frame.fault.clone()).flatten();
        if let Some(fault) = fault {
            let outcome = prepare_replay_fault(&mut state, &fault, &attempt);
            drop(state);
            return match outcome {
                PreparedReplayFault::Error(error) => {
                    emit_replay_fault(&attempt, &fault);
                    Box::pin(std::future::ready(Err(error)))
                }
                PreparedReplayFault::Pending => Box::pin(std::future::pending()),
            };
        }
        state.frames.pop_front();
        state.fault_used = false;
        state.consumed += 1;
        let response = frame.response;
        drop(state);
        let Some(response) = response else {
            return Box::pin(std::future::ready(Err(TransportError::provider_rejected(
                "replay frame has no response",
                true,
            ))));
        };
        Box::pin(std::future::ready(Ok(response.into())))
    }
}

enum PreparedReplayFault {
    Error(TransportError),
    Pending,
}

fn emit_replay_fault(attempt: &ProviderAttempt, fault: &ReplayFault) {
    drop(
        attempt
            .events
            .emit_lazy(AgentEventKind::ModelCallFailed, || {
                serde_json::json!({
                    "replay": true,
                    "fault": fault,
                    "attempt": attempt.attempt,
                })
            }),
    );
}

fn prepare_replay_fault(
    state: &mut ReplayState,
    fault: &ReplayFault,
    attempt: &ProviderAttempt,
) -> PreparedReplayFault {
    state.fault_used = true;
    if let Some(error) = fault.as_error() {
        if !replay_fault_retryable(fault, attempt) {
            state.frames.pop_front();
            state.fault_used = false;
            state.consumed += 1;
        }
        return PreparedReplayFault::Error(error);
    }
    // A hang/cancellation override is terminal from the recording's point of
    // view; the caller's cancellation drops this pending future without
    // consuming a later frame.
    state.frames.pop_front();
    state.fault_used = false;
    state.consumed += 1;
    PreparedReplayFault::Pending
}

fn replay_fault_retryable(fault: &ReplayFault, attempt: &ProviderAttempt) -> bool {
    if attempt.attempt >= attempt.max_attempts {
        return false;
    }
    match fault {
        ReplayFault::NotDispatched { .. } => true,
        ReplayFault::ProviderFailure { permanent, .. } => !permanent,
        ReplayFault::Ambiguous { .. } => matches!(
            attempt.recovery_capability,
            crate::RecoveryCapability::IdempotencyAndRetrieval
        ),
        ReplayFault::Hang | ReplayFault::Cancelled => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{DurableTurnCursor, ProviderTurnExecutor, RecoveryCapability};
    use hearth_agent_core::AgentError;
    use hearth_agent_runtime::spawn_agent;
    use tower::ServiceExt;

    fn recording() -> ReplayRecording {
        ReplayRecording {
            schema: "hsm.agent.replay.v1".into(),
            session_id: "replay-session".into(),
            expected_calls: 1,
            frames: vec![ReplayFrame {
                response: Some(ReplayChatResponse {
                    message: "fixture answer".into(),
                    tool_calls: vec![],
                    total_tokens: None,
                    reasoning: Vec::new(),
                    usage: Default::default(),
                    output_truncated: false,
                    output_stop: None,
                }),
                fault: None,
            }],
        }
    }

    #[tokio::test]
    async fn real_runtime_replays_without_provider_credentials() {
        let provider = ReplayProvider::new(recording()).unwrap();
        let executor = ProviderTurnExecutor::new(
            provider.clone(),
            RecoveryCapability::ReconcileOnly,
            DurableTurnCursor::fresh(),
        );
        let (agent, _events) = spawn_agent(executor).unwrap();
        let result = agent
            .prompt("ignored by fixture")
            .await
            .unwrap()
            .result()
            .await
            .unwrap();
        assert_eq!(result.final_message, "fixture answer");
        assert_eq!(provider.consumed_calls(), 1);
        provider.finish().unwrap();
    }

    #[tokio::test]
    async fn replay_fault_is_explicit_and_exact_consumption_is_enforced() {
        let mut fixture = recording();
        fixture.frames[0].fault = Some(ReplayFault::ProviderFailure {
            message: "fixture outage".into(),
            permanent: true,
        });
        let provider = ReplayProvider::new(fixture).unwrap();
        let executor = ProviderTurnExecutor::new(
            provider.clone(),
            RecoveryCapability::ReconcileOnly,
            DurableTurnCursor::fresh(),
        );
        let (agent, _events) = spawn_agent(executor).unwrap();
        let result = agent.prompt("ignored").await.unwrap().result().await;
        assert!(
            matches!(result, Err(AgentError::Turn(message)) if message.contains("fixture outage"))
        );
        assert!(provider.finish().is_ok());
    }

    #[tokio::test]
    async fn retryable_fault_reuses_one_recorded_response_slot() {
        let mut fixture = recording();
        fixture.frames[0].fault = Some(ReplayFault::NotDispatched {
            message: "fixture connect failure".into(),
        });
        let provider = ReplayProvider::new(fixture).unwrap();
        let executor = ProviderTurnExecutor::new(
            provider.clone(),
            RecoveryCapability::ReconcileOnly,
            DurableTurnCursor::fresh(),
        )
        .max_attempts(2);
        let (agent, _events) = spawn_agent(executor).unwrap();
        let result = agent
            .prompt("ignored")
            .await
            .unwrap()
            .result()
            .await
            .unwrap();
        assert_eq!(result.final_message, "fixture answer");
        assert_eq!(provider.consumed_calls(), 1);
        assert_eq!(provider.over_consumed_calls(), 0);
        provider.finish().unwrap();
    }

    #[tokio::test]
    async fn direct_turn_cancellation_stops_a_hanging_replay() {
        let mut fixture = recording();
        fixture.frames[0].fault = Some(ReplayFault::Hang);
        let provider = ReplayProvider::new(fixture).unwrap();
        let executor = ProviderTurnExecutor::new(
            provider.clone(),
            RecoveryCapability::ReconcileOnly,
            DurableTurnCursor::fresh(),
        );
        let (agent, _events) = spawn_agent(executor).unwrap();
        let turn = agent.prompt("ignored").await.unwrap();
        tokio::task::yield_now().await;
        assert!(turn.cancel());
        assert!(matches!(turn.result().await, Err(AgentError::Cancelled)));
        assert_eq!(provider.consumed_calls(), 1);
        provider.finish().unwrap();
    }

    #[tokio::test]
    async fn over_consumption_is_reported_at_finish() {
        let provider = ReplayProvider::new(recording()).unwrap();
        let (events, _stream) = hearth_agent_core::EventSink::channel("replay-session".into());
        let mut service = provider.clone();
        let attempt = crate::ProviderAttempt {
            messages: vec![],
            tools: vec![],
            detached_call_ids: Vec::new(),
            tool_choice: crate::ToolChoice::Auto,
            recovery_capability: RecoveryCapability::ReconcileOnly,
            idempotency_key: "replay-session:1".into(),
            attempt: 1,
            max_attempts: 1,
            events,
            trace: crate::TraceContext::none(),
        };
        let _ = service.ready().await.unwrap().call(attempt.clone()).await;
        let _ = service.ready().await.unwrap().call(attempt).await;
        assert_eq!(provider.over_consumed_calls(), 1);
        assert!(matches!(
            provider.finish(),
            Err(ReplayError::OverConsumed {
                expected: 1,
                attempts: 1
            })
        ));
    }

    #[tokio::test(start_paused = true)]
    async fn hang_override_can_be_cancelled_by_the_real_runtime() {
        let mut fixture = recording();
        fixture.frames[0].fault = Some(ReplayFault::Hang);
        let provider = ReplayProvider::new(fixture).unwrap();
        let executor = ProviderTurnExecutor::new(
            provider.clone(),
            RecoveryCapability::ReconcileOnly,
            DurableTurnCursor::fresh(),
        );
        let (agent, _events) = spawn_agent(executor).unwrap();
        let turn = agent.prompt("ignored").await.unwrap();
        tokio::task::yield_now().await;
        assert!(turn.cancel());
        assert!(matches!(turn.result().await, Err(AgentError::Cancelled)));
        assert_eq!(provider.consumed_calls(), 1);
    }

    #[test]
    fn malformed_recordings_fail_closed() {
        let mut fixture = recording();
        fixture.expected_calls = 2;
        assert!(matches!(
            ReplayProvider::new(fixture),
            Err(ReplayError::Invalid(_))
        ));
    }

    #[test]
    fn recorded_agent_event_jsonl_becomes_a_replay_fixture() {
        let event = serde_json::json!({
            "protocol_version": 1,
            "session_id": "jsonl-session",
            "seq": 1,
            "type": "model.call.completed",
            "payload": {
                "response": {
                    "message": "from jsonl",
                    "tool_calls": [],
                    "total_tokens": null
                }
            }
        });
        let recording = ReplayRecording::from_jsonl(&event.to_string()).unwrap();
        assert_eq!(recording.session_id, "jsonl-session");
        assert_eq!(recording.expected_calls, 1);
        assert_eq!(
            recording.frames[0].response.as_ref().unwrap().message,
            "from jsonl"
        );
    }

    #[test]
    fn recording_round_trips_through_agent_event_jsonl() {
        let mut fixture = recording();
        fixture.session_id = "round-trip".into();
        let jsonl = fixture.to_jsonl().unwrap();
        assert_eq!(jsonl.lines().count(), fixture.frames.len());
        let restored = ReplayRecording::from_jsonl(&jsonl).unwrap();
        assert_eq!(restored.session_id, "round-trip");
        assert_eq!(restored.expected_calls, fixture.expected_calls);
        assert_eq!(
            restored.frames[0].response.as_ref().unwrap().message,
            fixture.frames[0].response.as_ref().unwrap().message
        );
    }

    #[test]
    fn fault_only_frames_are_not_written_as_evidence() {
        let mut fixture = recording();
        fixture.frames[0].response = None;
        fixture.frames[0].fault = Some(ReplayFault::Hang);
        assert!(matches!(
            fixture.to_jsonl(),
            Err(ReplayError::Invalid(message)) if message.contains("no response")
        ));
    }

    #[test]
    fn chat_response_converts_to_its_replayable_subset() {
        let live = ChatResponse {
            message: "hello".into(),
            tool_calls: vec![crate::ProviderToolCall {
                id: "call_1".into(),
                name: "lookup".into(),
                arguments: "{}".into(),
            }],
            total_tokens: Some(12),
            provider_usage: Some(crate::ProviderUsage::default()),
            time_to_first_token_ms: Some(5),
            reasoning: Vec::new(),
            usage: crate::TokenUsage::default(),
            output_truncated: true,
            output_stop: None,
        };
        let replay = ReplayChatResponse::from(live.clone());
        let back = ChatResponse::from(replay);
        assert_eq!(back.message, live.message);
        assert_eq!(back.tool_calls, live.tool_calls);
        assert_eq!(back.total_tokens, Some(12));
        assert!(back.output_truncated);
    }

    #[test]
    fn versioned_override_sidecar_is_applied_without_changing_recording_shape() {
        let mut recording = recording();
        let overrides = ReplayOverrides {
            schema: "hsm.agent.replay.overrides.v1".into(),
            overrides: vec![ReplayOverride {
                frame: 0,
                fault: ReplayFault::ProviderFailure {
                    message: "synthetic outage".into(),
                    permanent: true,
                },
            }],
        };
        recording.apply_overrides(&overrides).unwrap();
        assert_eq!(recording.expected_calls, 1);
        assert!(matches!(
            recording.frames[0].fault,
            Some(ReplayFault::ProviderFailure {
                permanent: true,
                ..
            })
        ));
    }

    #[test]
    fn override_sidecar_rejects_duplicate_or_out_of_range_frames() {
        let recording = recording();
        let duplicate = ReplayOverrides {
            schema: "hsm.agent.replay.overrides.v1".into(),
            overrides: vec![
                ReplayOverride {
                    frame: 0,
                    fault: ReplayFault::Hang,
                },
                ReplayOverride {
                    frame: 0,
                    fault: ReplayFault::Cancelled,
                },
            ],
        };
        assert!(matches!(
            duplicate.validate_for(&recording),
            Err(ReplayError::Invalid(message)) if message.contains("more than one")
        ));
        let out_of_range = ReplayOverrides {
            schema: "hsm.agent.replay.overrides.v1".into(),
            overrides: vec![ReplayOverride {
                frame: 1,
                fault: ReplayFault::Hang,
            }],
        };
        assert!(matches!(
            out_of_range.validate_for(&recording),
            Err(ReplayError::Invalid(message)) if message.contains("outside recording")
        ));
    }
}

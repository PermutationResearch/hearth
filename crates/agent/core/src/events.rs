//! Typed, ordered agent event stream.
//!
//! ## Provenance (Apache-2.0 §4)
//!
//! Derived from nanocodex `crates/nanocodex-core/src/events.rs`, pinned at
//! commit `81386c9885c96c91fba235d634e391b198e660f1`
//! (<https://github.com/gakonst/nanocodex>, `MIT OR Apache-2.0`,
//! Copyright (c) 2026 Nanocodex Contributors). Vendored reference source lives
//! at `third_party/nanocodex/`; see its `PROVENANCE.md`.
//!
//! **Modifications from upstream:**
//! - `EventSink` is public (not `#[doc(hidden)]`): Company OS embedders emit
//!   events from their own turn executors, so the sink is API, not plumbing.
//! - Event kinds covering upstream's WebSocket warmup/connection lifecycle are
//!   omitted. Of upstream's transport kinds, only the four the Phase 2
//!   transport crate actually emits are ported (`model.call.*`,
//!   `model.attempt.retrying`); the rest stay out until something emits them.
//! - JSONL writer helpers are omitted until an embedder needs them.
//!
//! Ordering and drop semantics are ported unchanged: events carry a
//! monotonically increasing `seq` per session, and dropping the [`AgentEvents`]
//! receiver makes event production a silent no-op rather than an error.

use std::sync::{Arc, Mutex};

use futures_channel::mpsc;
use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use serde_json::value::{to_raw_value, RawValue};

/// Version stamped on every event so persisted streams stay decodable.
const PROTOCOL_VERSION: u32 = 1;

#[derive(Debug, thiserror::Error)]
pub enum EventError {
    #[error("failed to encode agent event")]
    Encode(#[source] serde_json::Error),
    #[error("{0:?} is owned by the agent driver and cannot be emitted by an executor")]
    ReservedLifecycle(AgentEventKind),
}

/// One ordered event emitted by an agent run.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct AgentEvent {
    pub protocol_version: u32,
    /// Session identifier shared by every event of one agent.
    pub session_id: Arc<str>,
    /// Monotonically increasing per-session sequence number, starting at 1.
    pub seq: u64,
    #[serde(rename = "type")]
    pub kind: AgentEventKind,
    pub payload: Box<RawValue>,
}

impl AgentEvent {
    /// Decodes the event payload into a caller-selected typed shape.
    ///
    /// # Errors
    ///
    /// Returns an error when the retained payload does not match `T`.
    pub fn decode_payload<T: serde::de::DeserializeOwned>(&self) -> Result<T, serde_json::Error> {
        serde_json::from_str(self.payload.get())
    }
}

/// Stable event categories emitted by the agent runtime.
///
/// Serialized names are wire contract: renaming one breaks every persisted
/// stream and external consumer, so additions are cheap but renames are not.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub enum AgentEventKind {
    #[serde(rename = "run.started")]
    RunStarted,
    #[serde(rename = "run.completed")]
    RunCompleted,
    #[serde(rename = "run.failed")]
    RunFailed,
    #[serde(rename = "run.error")]
    RunError,
    #[serde(rename = "assistant.delta")]
    AssistantDelta,
    #[serde(rename = "assistant.message")]
    AssistantMessage,
    #[serde(rename = "reasoning.summary.delta")]
    ReasoningSummaryDelta,
    #[serde(rename = "tool.call")]
    ToolCall,
    #[serde(rename = "tool.result")]
    ToolResult,
    #[serde(rename = "model.call.started")]
    ModelCallStarted,
    /// Provider adapter encoded the exact wire request and its stable cache
    /// identity. A digest is identity evidence, never proof of a cache hit.
    #[serde(rename = "model.request.encoded")]
    ModelRequestEncoded,
    #[serde(rename = "model.call.completed")]
    ModelCallCompleted,
    #[serde(rename = "model.call.failed")]
    ModelCallFailed,
    /// A deferred-compaction lifecycle event: planned, repaired, installed,
    /// refused, or invalidated. The payload carries the compaction receipt
    /// and validation evidence on install — the ledger's persistence source.
    #[serde(rename = "context.compaction")]
    ContextCompaction,
    #[serde(rename = "model.attempt.retrying")]
    ModelAttemptRetrying,
    /// The executor parked at a boundary on a cooperative pause request. The
    /// turn is still live; no history was committed.
    #[serde(rename = "turn.paused")]
    TurnPaused,
    /// The executor left the parked state and continued the same turn.
    #[serde(rename = "turn.resumed")]
    TurnResumed,
}

impl AgentEventKind {
    /// Returns whether this event belongs exclusively to the lifecycle driver.
    #[must_use]
    pub const fn is_lifecycle(self) -> bool {
        matches!(
            self,
            Self::RunStarted | Self::RunCompleted | Self::RunFailed | Self::RunError
        )
    }

    /// Returns whether this event completes a turn.
    #[must_use]
    pub const fn is_terminal(self) -> bool {
        matches!(self, Self::RunCompleted | Self::RunFailed)
    }
}

/// The receiving half of an agent's typed event stream.
pub struct AgentEvents {
    receiver: Option<mpsc::UnboundedReceiver<AgentEvent>>,
}

impl AgentEvents {
    /// Receives the next event, or `None` after all emitters are dropped.
    pub async fn recv(&mut self) -> Option<AgentEvent> {
        match self.receiver.as_mut() {
            Some(receiver) => receiver.next().await,
            None => None,
        }
    }
}

/// Emission handle held by the driver and by turn executors.
///
/// Cloneable; all clones share one sequence counter, so interleaved emitters
/// still produce a totally ordered stream.
#[derive(Clone)]
pub struct EventSink {
    session_id: Arc<str>,
    next_seq: Option<Arc<Mutex<u64>>>,
    sender: Option<mpsc::UnboundedSender<AgentEvent>>,
}

impl EventSink {
    /// Creates a connected sink/stream pair for one agent session.
    #[must_use]
    pub fn channel(session_id: String) -> (Self, AgentEvents) {
        let (sender, receiver) = mpsc::unbounded();
        (
            Self {
                session_id: session_id.into(),
                next_seq: Some(Arc::new(Mutex::new(1))),
                sender: Some(sender),
            },
            AgentEvents {
                receiver: Some(receiver),
            },
        )
    }

    /// Creates a zero-observation sink and an already-closed stream.
    ///
    /// This is the kernel default: result-only embedders allocate no event
    /// payloads or live channel. Runtime surfaces that expose events must opt
    /// into [`Self::channel`] through `AgentBuilder::with_events`.
    #[must_use]
    pub fn noop(session_id: String) -> (Self, AgentEvents) {
        (
            Self {
                session_id: session_id.into(),
                next_seq: None,
                sender: None,
            },
            AgentEvents { receiver: None },
        )
    }

    #[must_use]
    pub fn session_id(&self) -> &str {
        &self.session_id
    }

    /// Emits an event when a receiver is present and otherwise discards it.
    ///
    /// A dropped receiver is deliberately not an error: an embedder that only
    /// wants turn results must not pay for, or crash on, event production.
    ///
    /// # Errors
    ///
    /// Returns an error when the payload cannot be converted to JSON.
    /// Emits an already-constructed payload. Observed product surfaces may use
    /// this compatibility form; result-only/minimal paths should use
    /// [`Self::emit_lazy`] so disabled observation avoids payload work.
    pub fn emit<P: Serialize>(&self, kind: AgentEventKind, payload: P) -> Result<(), EventError> {
        if kind.is_lifecycle() {
            return Err(EventError::ReservedLifecycle(kind));
        }
        self.emit_inner_with(kind, || payload)
    }

    /// Emits an event whose payload is constructed only when observation is
    /// active. The factory is synchronous and unboxed, so disabled observation
    /// adds no payload allocation, cloning, or formatting work.
    pub fn emit_lazy<P, F>(&self, kind: AgentEventKind, payload: F) -> Result<(), EventError>
    where
        P: Serialize,
        F: FnOnce() -> P,
    {
        if kind.is_lifecycle() {
            return Err(EventError::ReservedLifecycle(kind));
        }
        self.emit_inner_with(kind, payload)
    }

    pub(crate) fn emit_lifecycle<P, F>(
        &self,
        kind: AgentEventKind,
        payload: F,
    ) -> Result<(), EventError>
    where
        P: Serialize,
        F: FnOnce() -> P,
    {
        debug_assert!(kind.is_lifecycle());
        self.emit_inner_with(kind, payload)
    }

    fn emit_inner_with<P, F>(&self, kind: AgentEventKind, payload: F) -> Result<(), EventError>
    where
        P: Serialize,
        F: FnOnce() -> P,
    {
        // Dropping the receiver is the explicit opt-out from observability.
        // Check before serialization so a result-only embedder does not pay
        // for RawValue allocation, sequence allocation, or channel work.
        let Some(sender) = &self.sender else {
            return Ok(());
        };
        if sender.is_closed() {
            return Ok(());
        }
        let payload = to_raw_value(&payload()).map_err(EventError::Encode)?;
        // Assignment and enqueueing form one ordered operation across clones.
        let mut next_seq = self
            .next_seq
            .as_ref()
            .expect("connected event sink has a sequence counter")
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let seq = *next_seq;
        *next_seq = next_seq.wrapping_add(1);
        drop(sender.unbounded_send(AgentEvent {
            protocol_version: PROTOCOL_VERSION,
            session_id: Arc::clone(&self.session_id),
            seq,
            kind,
            payload,
        }));
        drop(next_seq);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    use serde::ser::{Serialize, Serializer};
    use serde_json::json;

    use super::{AgentEventKind, EventSink};

    struct FailsSerialization;

    impl Serialize for FailsSerialization {
        fn serialize<S>(&self, _: S) -> Result<S::Ok, S::Error>
        where
            S: Serializer,
        {
            Err(serde::ser::Error::custom("serialization should be skipped"))
        }
    }

    #[tokio::test]
    async fn events_are_ordered_and_receiver_drop_is_not_an_error() {
        let (sink, mut events) = EventSink::channel("session-1".to_owned());
        sink.emit_lifecycle(AgentEventKind::RunStarted, || json!({ "n": 1 }))
            .unwrap();
        sink.emit_lifecycle(AgentEventKind::RunCompleted, || json!({ "n": 2 }))
            .unwrap();
        let first = events.recv().await.unwrap();
        let second = events.recv().await.unwrap();
        assert_eq!((first.seq, first.kind), (1, AgentEventKind::RunStarted));
        assert_eq!((second.seq, second.kind), (2, AgentEventKind::RunCompleted));
        assert_eq!(
            second.decode_payload::<serde_json::Value>().unwrap()["n"],
            2
        );
        drop(events);
        sink.emit_lifecycle(AgentEventKind::RunFailed, || json!({}))
            .unwrap();
    }

    #[test]
    fn dropped_receiver_skips_payload_serialization() {
        let (sink, events) = EventSink::channel("session-no-events".to_owned());
        drop(events);
        sink.emit_lazy(AgentEventKind::ToolCall, || FailsSerialization)
            .expect("a disabled event sink is a no-op");
    }

    #[tokio::test]
    async fn noop_sink_is_closed_and_skips_payload_serialization() {
        let (sink, mut events) = EventSink::noop("session-noop".to_owned());
        sink.emit_lazy(AgentEventKind::ToolCall, || FailsSerialization)
            .expect("the default no-op sink must not serialize payloads");
        assert!(events.recv().await.is_none());
    }

    #[test]
    fn noop_sink_does_not_construct_lazy_payloads() {
        let (sink, _events) = EventSink::noop("session-noop-lazy".to_owned());
        let constructed = AtomicBool::new(false);
        sink.emit_lazy(AgentEventKind::ToolCall, || {
            constructed.store(true, Ordering::Relaxed);
            json!({"unnecessary": "allocation"})
        })
        .expect("the default no-op sink must skip payload construction");
        assert!(!constructed.load(Ordering::Relaxed));
    }

    #[test]
    fn dropped_receiver_does_not_construct_lazy_payloads() {
        let (sink, events) = EventSink::channel("session-dropped-lazy".to_owned());
        drop(events);
        let constructed = AtomicBool::new(false);
        sink.emit_lazy(AgentEventKind::ToolCall, || {
            constructed.store(true, Ordering::Relaxed);
            json!({"unnecessary": "allocation"})
        })
        .expect("a dropped observer must skip payload construction");
        assert!(!constructed.load(Ordering::Relaxed));
    }

    #[tokio::test]
    async fn connected_sink_constructs_one_payload_and_preserves_sequence() {
        let (sink, mut events) = EventSink::channel("session-connected-lazy".to_owned());
        let constructed = AtomicUsize::new(0);
        sink.emit_lazy(AgentEventKind::ToolCall, || {
            constructed.fetch_add(1, Ordering::Relaxed);
            json!({"call_id": "c1"})
        })
        .unwrap();
        let event = events.recv().await.unwrap();
        assert_eq!(constructed.load(Ordering::Relaxed), 1);
        assert_eq!(event.seq, 1);
        assert_eq!(
            event.decode_payload::<serde_json::Value>().unwrap()["call_id"],
            "c1"
        );
    }

    #[tokio::test]
    async fn serialization_failure_does_not_consume_a_sequence() {
        let (sink, mut events) = EventSink::channel("session-encode-failure".to_owned());
        assert!(sink
            .emit_lazy(AgentEventKind::ToolCall, || FailsSerialization)
            .is_err());
        sink.emit_lazy(AgentEventKind::ToolResult, || json!({"ok": true}))
            .unwrap();
        assert_eq!(events.recv().await.unwrap().seq, 1);
    }

    #[test]
    fn reserved_lifecycle_rejection_does_not_construct_a_payload() {
        let (sink, _events) = EventSink::channel("session-reserved-lazy".to_owned());
        let constructed = AtomicBool::new(false);
        assert!(matches!(
            sink.emit_lazy(AgentEventKind::RunStarted, || {
                constructed.store(true, Ordering::Relaxed);
                json!({})
            }),
            Err(super::EventError::ReservedLifecycle(
                AgentEventKind::RunStarted
            ))
        ));
        assert!(!constructed.load(Ordering::Relaxed));
    }

    #[test]
    fn noop_lifecycle_does_not_construct_a_payload() {
        let (sink, _events) = EventSink::noop("session-noop-lifecycle".to_owned());
        let constructed = AtomicBool::new(false);
        sink.emit_lifecycle(AgentEventKind::RunStarted, || {
            constructed.store(true, Ordering::Relaxed);
            json!({})
        })
        .unwrap();
        assert!(!constructed.load(Ordering::Relaxed));
    }

    #[tokio::test]
    async fn cloned_sinks_share_one_ordered_sequence() {
        let (sink, mut events) = EventSink::channel("session-2".to_owned());
        let clone = sink.clone();
        sink.emit_lazy(AgentEventKind::ToolCall, || json!({}))
            .unwrap();
        clone
            .emit_lazy(AgentEventKind::ToolResult, || json!({}))
            .unwrap();
        sink.emit_lazy(AgentEventKind::AssistantMessage, || json!({}))
            .unwrap();
        let seqs: Vec<u64> = [
            events.recv().await.unwrap(),
            events.recv().await.unwrap(),
            events.recv().await.unwrap(),
        ]
        .iter()
        .map(|event| event.seq)
        .collect();
        assert_eq!(seqs, vec![1, 2, 3]);
    }

    #[test]
    fn event_kind_wire_names_are_pinned() {
        // These strings are wire contract; a rename must fail a test, not slip
        // through review.
        for (kind, wire) in [
            (AgentEventKind::RunStarted, "\"run.started\""),
            (AgentEventKind::RunCompleted, "\"run.completed\""),
            (AgentEventKind::RunFailed, "\"run.failed\""),
            (AgentEventKind::RunError, "\"run.error\""),
            (AgentEventKind::AssistantDelta, "\"assistant.delta\""),
            (AgentEventKind::AssistantMessage, "\"assistant.message\""),
            (
                AgentEventKind::ReasoningSummaryDelta,
                "\"reasoning.summary.delta\"",
            ),
            (AgentEventKind::ToolCall, "\"tool.call\""),
            (AgentEventKind::ToolResult, "\"tool.result\""),
            (AgentEventKind::ModelCallStarted, "\"model.call.started\""),
            (
                AgentEventKind::ModelRequestEncoded,
                "\"model.request.encoded\"",
            ),
            (
                AgentEventKind::ModelCallCompleted,
                "\"model.call.completed\"",
            ),
            (AgentEventKind::ModelCallFailed, "\"model.call.failed\""),
            (
                AgentEventKind::ModelAttemptRetrying,
                "\"model.attempt.retrying\"",
            ),
        ] {
            assert_eq!(serde_json::to_string(&kind).unwrap(), wire);
        }
    }

    #[test]
    fn only_run_completed_and_run_failed_are_terminal() {
        for kind in [
            AgentEventKind::RunStarted,
            AgentEventKind::RunError,
            AgentEventKind::AssistantDelta,
            AgentEventKind::AssistantMessage,
            AgentEventKind::ReasoningSummaryDelta,
            AgentEventKind::ToolCall,
            AgentEventKind::ToolResult,
            AgentEventKind::ModelCallStarted,
            AgentEventKind::ModelRequestEncoded,
            AgentEventKind::ModelCallCompleted,
            AgentEventKind::ModelCallFailed,
            AgentEventKind::ModelAttemptRetrying,
        ] {
            assert!(!kind.is_terminal());
        }
        assert!(AgentEventKind::RunCompleted.is_terminal());
        assert!(AgentEventKind::RunFailed.is_terminal());
    }

    #[test]
    fn executors_cannot_forge_lifecycle_events() {
        let (sink, _events) = EventSink::channel("s".into());
        for kind in [
            AgentEventKind::RunStarted,
            AgentEventKind::RunCompleted,
            AgentEventKind::RunFailed,
            AgentEventKind::RunError,
        ] {
            assert!(matches!(
                sink.emit_lazy(kind, || json!({})),
                Err(super::EventError::ReservedLifecycle(rejected)) if rejected == kind
            ));
        }
    }
}

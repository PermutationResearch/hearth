//! Experimental AKV policy for explicitly selected compatible inference servers.
//!
//! The complete transcript and operation schedule travel with every request.
//! This policy does not edit messages or depend on a resident server session.

use std::collections::{BTreeMap, HashSet, VecDeque};
use std::fmt;
use std::num::NonZeroUsize;

use serde_json::{json, Value};

/// Rolling retention of completed tool results with periodic key repositioning.
///
/// Only tool-result cache is dropped. User messages, assistant text, reasoning,
/// and tool-call declarations remain intact. The caller must supply append-only,
/// finalized wire history and a server implementing AKV's extra request fields.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct AkvCachePolicy {
    retain_tool_results: NonZeroUsize,
    reposition_every: NonZeroUsize,
}

/// Invalid cache-policy configuration or malformed tool-call history.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum AkvPolicyError {
    ZeroRetention,
    ZeroRepositionInterval,
    InvalidPayload(&'static str),
}

impl fmt::Display for AkvPolicyError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ZeroRetention => formatter.write_str("AKV retention must be greater than zero"),
            Self::ZeroRepositionInterval => {
                formatter.write_str("AKV reposition interval must be greater than zero")
            }
            Self::InvalidPayload(reason) => write!(formatter, "invalid AKV request: {reason}"),
        }
    }
}

impl std::error::Error for AkvPolicyError {}

impl AkvCachePolicy {
    /// Retain the newest `retain_tool_results` and reposition every N groups.
    ///
    /// A group is one assistant tool-call message and all matching tool results.
    /// Repositioning runs at the configured completed-group interval only when
    /// a drop has occurred since the preceding reposition operation.
    ///
    /// # Errors
    /// Returns an error when either parameter is zero.
    pub fn new(
        retain_tool_results: usize,
        reposition_every: usize,
    ) -> Result<Self, AkvPolicyError> {
        Ok(Self {
            retain_tool_results: NonZeroUsize::new(retain_tool_results)
                .ok_or(AkvPolicyError::ZeroRetention)?,
            reposition_every: NonZeroUsize::new(reposition_every)
                .ok_or(AkvPolicyError::ZeroRepositionInterval)?,
        })
    }

    /// Add the full deterministic AKV schedule to a finalized request payload.
    ///
    /// Indices address the original `messages` array. Earlier operations remain
    /// present as the transcript grows, so retries and fresh clients reconstruct
    /// the same cache semantics. A partial parallel tool group is left intact.
    /// No request fields are mutated unless validation succeeds.
    ///
    /// # Errors
    /// Refuses a missing message array, an existing cache-operation schedule, or
    /// malformed/interleaved tool groups. This method does not validate backend
    /// support: enabling this policy is an explicit host configuration choice.
    pub fn apply(&self, payload: &mut Value) -> Result<(), AkvPolicyError> {
        use AkvPolicyError::InvalidPayload;
        let object = payload
            .as_object()
            .ok_or(InvalidPayload("expected a JSON object"))?;
        if object.contains_key("drop_message") || object.contains_key("reposition") {
            return Err(InvalidPayload("cache operations are already present"));
        }
        let messages = object
            .get("messages")
            .and_then(Value::as_array)
            .ok_or(InvalidPayload("expected a messages array"))?;
        let mut pending = HashSet::new();
        let mut group_results = Vec::new();
        let mut retained = VecDeque::new();
        let mut drops: BTreeMap<String, Vec<usize>> = BTreeMap::new();
        let mut reposition = Vec::new();
        let mut completed_groups = 0_usize;
        let mut positions_dirty = false;
        for (index, message) in messages.iter().enumerate() {
            let role = message
                .get("role")
                .and_then(Value::as_str)
                .ok_or(InvalidPayload("a message lacks a role"))?;
            if role == "tool" {
                let call_id = message
                    .get("tool_call_id")
                    .and_then(Value::as_str)
                    .ok_or(InvalidPayload("a tool result lacks its call id"))?;
                if !pending.remove(call_id) {
                    return Err(InvalidPayload("a tool result has no pending matching call"));
                }
                group_results.push(index);
                if pending.is_empty() {
                    completed_groups += 1;
                    retained.extend(group_results.drain(..));
                    let mut removed = Vec::new();
                    while retained.len() > self.retain_tool_results.get() {
                        if let Some(oldest) = retained.pop_front() {
                            removed.push(oldest);
                        }
                    }
                    if !removed.is_empty() {
                        drops.insert(index.to_string(), removed);
                        positions_dirty = true;
                    }
                    if completed_groups.is_multiple_of(self.reposition_every.get())
                        && positions_dirty
                    {
                        reposition.push(index);
                        positions_dirty = false;
                    }
                }
                continue;
            }
            if !pending.is_empty() {
                return Err(InvalidPayload(
                    "a tool-call group is interrupted before all results arrive",
                ));
            }
            if let Some(calls) = message.get("tool_calls").and_then(Value::as_array) {
                if !calls.is_empty() && role != "assistant" {
                    return Err(InvalidPayload(
                        "only assistant messages may declare tool calls",
                    ));
                }
                for call in calls {
                    let id = call
                        .get("id")
                        .and_then(Value::as_str)
                        .filter(|id| !id.is_empty())
                        .ok_or(InvalidPayload("a tool call lacks its id"))?;
                    if !pending.insert(id) {
                        return Err(InvalidPayload("a tool-call group repeats a call id"));
                    }
                }
            }
        }
        payload["drop_message"] = json!(drops);
        payload["reposition"] = json!(reposition);
        Ok(())
    }
}

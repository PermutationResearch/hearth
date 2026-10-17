//! Component-owned runtime invariants and pure event projections.
//!
//! This module intentionally sits beside the canonical runtime lifecycle. It
//! observes `AgentEvent` values and never becomes an execution or persistence
//! authority: PostgreSQL/event ledgers remain authoritative, while invariant
//! reports and projection snapshots are disposable diagnostics/read models.

use std::collections::{BTreeMap, BTreeSet};

use hearth_agent_core::{AgentEvent, AgentEventKind};
use serde::Serialize;
use serde_json::{json, Value};

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum InvariantStatus {
    Pass,
    Fail,
    /// The event slice did not contain the component evidence this invariant
    /// checks. This is intentionally distinct from Pass so an advisory report
    /// cannot claim enforcement merely because no relevant event was emitted.
    NotApplicable,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct InvariantReport {
    pub id: &'static str,
    pub owner: &'static str,
    pub status: InvariantStatus,
    pub detail: String,
}

#[derive(Clone, Copy, Debug)]
struct RuntimeInvariant {
    id: &'static str,
    owner: &'static str,
    evaluate: fn(&[AgentEvent]) -> InvariantEvaluation,
}

#[derive(Debug)]
enum InvariantEvaluation {
    Pass(String),
    Fail(String),
    NotApplicable(String),
}

#[derive(Clone, Copy, Debug)]
pub struct RuntimeInvariantRegistry {
    invariants: &'static [RuntimeInvariant],
}

/// Returns the component-owned invariant registry for the canonical event
/// protocol. Each invariant names the module that owns the behavior it checks.
#[must_use]
pub const fn runtime_invariants() -> RuntimeInvariantRegistry {
    RuntimeInvariantRegistry {
        invariants: &[
            RuntimeInvariant {
                id: "model_input_reconstructable",
                owner: "hearth-agent-transport::ProviderTurnExecutor",
                evaluate: model_input_reconstructable,
            },
            RuntimeInvariant {
                id: "tool_call_result_pairing",
                owner: "hearth-agent-transport::ProviderTurnExecutor",
                evaluate: tool_call_result_pairing,
            },
            RuntimeInvariant {
                id: "exactly_one_terminal_event",
                owner: "hearth-agent-core::Agent",
                evaluate: exactly_one_terminal_event,
            },
            RuntimeInvariant {
                id: "workflow_subagent_lifecycle_pairing",
                owner: "company_os::workflow_frame_operations",
                evaluate: workflow_subagent_lifecycle_pairing,
            },
            RuntimeInvariant {
                id: "sandbox_policy_matches_enforcement",
                owner: "company_os::extension_host_dispatch",
                evaluate: sandbox_policy_matches_enforcement,
            },
        ],
    }
}

impl RuntimeInvariantRegistry {
    #[must_use]
    pub fn evaluate(&self, events: &[AgentEvent]) -> Vec<InvariantReport> {
        self.invariants
            .iter()
            .map(|invariant| match (invariant.evaluate)(events) {
                InvariantEvaluation::Pass(detail) => InvariantReport {
                    id: invariant.id,
                    owner: invariant.owner,
                    status: InvariantStatus::Pass,
                    detail,
                },
                InvariantEvaluation::Fail(detail) => InvariantReport {
                    id: invariant.id,
                    owner: invariant.owner,
                    status: InvariantStatus::Fail,
                    detail,
                },
                InvariantEvaluation::NotApplicable(detail) => InvariantReport {
                    id: invariant.id,
                    owner: invariant.owner,
                    status: InvariantStatus::NotApplicable,
                    detail,
                },
            })
            .collect()
    }

    #[must_use]
    pub const fn len(&self) -> usize {
        self.invariants.len()
    }

    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.invariants.is_empty()
    }
}

fn payload(event: &AgentEvent) -> Result<Value, String> {
    serde_json::from_str(event.payload.get())
        .map_err(|error| format!("event seq {} has invalid JSON payload: {error}", event.seq))
}

fn model_input_reconstructable(events: &[AgentEvent]) -> InvariantEvaluation {
    let mut observed = false;
    let mut compact_observed = false;
    for event in events
        .iter()
        .filter(|event| event.kind == AgentEventKind::ModelCallStarted)
    {
        let value = match payload(event) {
            Ok(value) => value,
            Err(error) => return InvariantEvaluation::Fail(error),
        };
        // The transport uses the stable model-call event family for a
        // context-maintenance marker so operators can see trimming in the
        // same ordered stream. It is not a provider dispatch and therefore
        // has no model input to reconstruct.
        if value.get("note").and_then(Value::as_str) == Some("context trim") {
            continue;
        }
        if value.get("event_detail").and_then(Value::as_str) == Some("compact") {
            compact_observed = true;
            continue;
        }
        observed = true;
        let input: Option<&Value> = value
            .get("input")
            .filter(|input| input.get("messages").is_some() && input.get("tools").is_some());
        if input.is_none() {
            return InvariantEvaluation::Fail(format!(
                "model.call.started seq {} lacks reconstructable input.messages/tools",
                event.seq
            ));
        }
    }
    if observed {
        InvariantEvaluation::Pass("model-call inputs are reconstructable".into())
    } else if compact_observed {
        InvariantEvaluation::NotApplicable(
            "model-call inputs were intentionally omitted from compact events".into(),
        )
    } else {
        InvariantEvaluation::NotApplicable(
            "no provider model-call input events were observed".into(),
        )
    }
}

fn tool_call_result_pairing(events: &[AgentEvent]) -> InvariantEvaluation {
    let mut open: BTreeSet<String> = BTreeSet::new();
    let mut observed = false;
    for event in events {
        match event.kind {
            AgentEventKind::ToolCall => {
                observed = true;
                let value = match payload(event) {
                    Ok(value) => value,
                    Err(error) => return InvariantEvaluation::Fail(error),
                };
                let Some(call_id) = value.get("call_id").and_then(Value::as_str) else {
                    return InvariantEvaluation::Fail(format!(
                        "tool.call seq {} lacks call_id",
                        event.seq
                    ));
                };
                if !open.insert(call_id.to_owned()) {
                    return InvariantEvaluation::Fail(format!(
                        "tool.call {call_id:?} was emitted twice"
                    ));
                }
            }
            AgentEventKind::ToolResult => {
                observed = true;
                let value = match payload(event) {
                    Ok(value) => value,
                    Err(error) => return InvariantEvaluation::Fail(error),
                };
                let Some(call_id) = value.get("call_id").and_then(Value::as_str) else {
                    return InvariantEvaluation::Fail(format!(
                        "tool.result seq {} lacks call_id",
                        event.seq
                    ));
                };
                if !open.remove(call_id) {
                    return InvariantEvaluation::Fail(format!(
                        "tool.result {call_id:?} has no preceding call"
                    ));
                }
            }
            _ => {}
        }
    }
    if let Some(call_id) = open.into_iter().next() {
        return InvariantEvaluation::Fail(format!("tool.call {call_id:?} has no result"));
    }
    if !observed {
        InvariantEvaluation::NotApplicable("no tool call/result events were observed".into())
    } else {
        InvariantEvaluation::Pass("tool calls and results are paired".into())
    }
}

fn exactly_one_terminal_event(events: &[AgentEvent]) -> InvariantEvaluation {
    let terminals: Vec<_> = events
        .iter()
        .filter(|event| event.kind.is_terminal())
        .collect();
    if terminals.len() != 1 {
        return InvariantEvaluation::Fail(format!(
            "expected exactly one terminal event, got {}",
            terminals.len()
        ));
    }
    if events.last().map(|event| event.seq) != terminals.first().map(|event| event.seq) {
        return InvariantEvaluation::Fail("terminal event must be the final event".into());
    }
    InvariantEvaluation::Pass("exactly one terminal event is final".into())
}

fn workflow_subagent_lifecycle_pairing(events: &[AgentEvent]) -> InvariantEvaluation {
    let mut children: BTreeMap<String, String> = BTreeMap::new();
    let mut observed = false;
    for event in events {
        let value = match payload(event) {
            Ok(value) => value,
            Err(error) => return InvariantEvaluation::Fail(error),
        };
        let Some(child_id) = value.get("child_id").and_then(Value::as_str) else {
            continue;
        };
        let Some(child_event) = value.get("child_event").and_then(Value::as_str) else {
            continue;
        };
        observed = true;
        match child_event {
            "started" => {
                if children
                    .insert(child_id.to_owned(), "started".to_owned())
                    .is_some()
                {
                    return InvariantEvaluation::Fail(format!("child {child_id:?} started twice"));
                }
            }
            "completed" | "failed" | "cancelled" if children.remove(child_id).is_none() => {
                return InvariantEvaluation::Fail(format!(
                    "child {child_id:?} finished without start"
                ));
            }
            _ => {}
        }
    }
    if let Some((child, _)) = children.into_iter().next() {
        return InvariantEvaluation::Fail(format!(
            "child {child:?} has no terminal lifecycle event"
        ));
    }
    if !observed {
        InvariantEvaluation::NotApplicable(
            "no workflow/subagent child lifecycle events were observed".into(),
        )
    } else {
        InvariantEvaluation::Pass("workflow/subagent child lifecycles are paired".into())
    }
}

fn sandbox_policy_matches_enforcement(events: &[AgentEvent]) -> InvariantEvaluation {
    let mut observed = false;
    for event in events {
        let value = match payload(event) {
            Ok(value) => value,
            Err(error) => return InvariantEvaluation::Fail(error),
        };
        let policy = value.get("sandbox_policy_digest").and_then(Value::as_str);
        let enforced = value.get("sandbox_enforced_digest").and_then(Value::as_str);
        if policy.is_none() && enforced.is_none() {
            continue;
        }
        observed = true;
        if policy.is_none() {
            return InvariantEvaluation::Fail(format!(
                "sandbox enforcement digest at seq {} has no policy digest",
                event.seq
            ));
        }
        if enforced != policy {
            return InvariantEvaluation::Fail(format!(
                "sandbox policy/enforcement mismatch at seq {}",
                event.seq
            ));
        }
    }
    if observed {
        InvariantEvaluation::Pass("sandbox policy and enforcement digests match".into())
    } else {
        InvariantEvaluation::NotApplicable(
            "no sandbox policy/enforcement evidence was observed".into(),
        )
    }
}

/// Versioned pure read-model reducer contract.
pub trait Projection {
    fn id(&self) -> &'static str;
    fn state_version(&self) -> u32;
    fn init(&self) -> Value;
    fn apply(&self, state: &mut Value, event: &AgentEvent) -> Result<(), ProjectionError>;
    fn view(&self, state: &Value) -> Value;
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct ProjectionSnapshot {
    pub projection_id: &'static str,
    pub state_version: u32,
    pub watermark: u64,
    pub state: Value,
    pub view: Value,
}

#[derive(Clone, Debug, Eq, PartialEq, thiserror::Error)]
pub enum ProjectionError {
    #[error("event sequence is not strictly increasing: previous={previous}, current={current}")]
    NonMonotonicSequence { previous: u64, current: u64 },
    #[error("projection {projection_id} rejected event seq {seq}: {reason}")]
    Rejected {
        projection_id: &'static str,
        seq: u64,
        reason: String,
    },
}

/// Fold a projection over an append-only event slice. The caller may discard
/// the snapshot and rebuild it from PostgreSQL-backed events at any time.
pub fn fold_projection<P: Projection>(
    projection: &P,
    events: &[AgentEvent],
) -> Result<ProjectionSnapshot, ProjectionError> {
    let mut state = projection.init();
    let mut watermark = 0;
    for event in events {
        if event.seq <= watermark {
            return Err(ProjectionError::NonMonotonicSequence {
                previous: watermark,
                current: event.seq,
            });
        }
        projection.apply(&mut state, event)?;
        watermark = event.seq;
    }
    let view = projection.view(&state);
    Ok(ProjectionSnapshot {
        projection_id: projection.id(),
        state_version: projection.state_version(),
        watermark,
        state,
        view,
    })
}

/// Minimal run-story projection demonstrating the reducer contract.
#[derive(Clone, Copy, Debug)]
pub struct RunSummaryProjection;

impl Projection for RunSummaryProjection {
    fn id(&self) -> &'static str {
        "run_summary"
    }

    fn state_version(&self) -> u32 {
        1
    }

    fn init(&self) -> Value {
        json!({"tool_calls": 0, "tool_results": 0, "terminal": Value::Null})
    }

    fn apply(&self, state: &mut Value, event: &AgentEvent) -> Result<(), ProjectionError> {
        let object = state
            .as_object_mut()
            .ok_or_else(|| ProjectionError::Rejected {
                projection_id: self.id(),
                seq: event.seq,
                reason: "run summary state is not an object".into(),
            })?;
        match event.kind {
            AgentEventKind::ToolCall => {
                let count = object
                    .get("tool_calls")
                    .and_then(Value::as_u64)
                    .unwrap_or(0);
                object.insert("tool_calls".into(), json!(count + 1));
            }
            AgentEventKind::ToolResult => {
                let count = object
                    .get("tool_results")
                    .and_then(Value::as_u64)
                    .unwrap_or(0);
                object.insert("tool_results".into(), json!(count + 1));
            }
            kind if kind.is_terminal() => {
                object.insert("terminal".into(), json!(kind));
            }
            _ => {}
        }
        Ok(())
    }

    fn view(&self, state: &Value) -> Value {
        state.clone()
    }
}

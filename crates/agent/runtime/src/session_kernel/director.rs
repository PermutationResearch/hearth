//! Generic replayable Director/continuation stack.
//!
//! Directors own candidate-yield decisions, not Company OS task authority.
//! Their durable state is the small serializable DirectorFrame; an adapter
//! registered by name supplies the behavior used to resume that frame.

use std::collections::BTreeMap;
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const DIRECTOR_SCHEMA_V1: &str = "hsm.agent.director.v1";

#[derive(Clone, Debug, Deserialize, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize)]
pub struct DirectorId(String);

impl DirectorId {
    pub fn new(value: impl Into<String>) -> Result<Self, DirectorError> {
        let value = value.into();
        validate_identifier(&value)?;
        Ok(Self(value))
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Display for DirectorId {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.0)
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DirectorFrame {
    pub id: DirectorId,
    pub name: String,
    pub state: Value,
    pub steps: u64,
    pub max_steps: u64,
}

impl DirectorFrame {
    pub fn new(
        id: DirectorId,
        name: impl Into<String>,
        state: Value,
        max_steps: u64,
    ) -> Result<Self, DirectorError> {
        let name = name.into();
        validate_identifier(&name)?;
        validate_step_limit(max_steps)?;
        validate_state(&state)?;
        Ok(Self {
            id,
            name,
            state,
            steps: 0,
            max_steps,
        })
    }
}

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DirectorContext {
    pub session_version: u64,
    pub candidate: Value,
    pub budget_remaining: u64,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "decision", rename_all = "snake_case")]
pub enum DirectorDecision {
    Pass,
    Continue { reason: String },
    ContinueWithState { state: Value, reason: String },
    Yield { value: Value },
    Push { frame: DirectorFrame },
    Done { value: Option<Value> },
    Fail { error: String },
}

impl DirectorDecision {
    #[must_use]
    pub const fn is_terminal(&self) -> bool {
        matches!(self, Self::Done { .. } | Self::Fail { .. })
    }
}

/// Behavior adapter for one Director name. All restartable state belongs in
/// the frame, so this trait can be reconstructed after a process restart.
pub trait Continuation: Send + Sync {
    fn name(&self) -> &str;
    fn resume(
        &self,
        frame: &DirectorFrame,
        context: &DirectorContext,
    ) -> Result<DirectorDecision, DirectorError>;
}

#[derive(Clone, Default)]
pub struct DirectorRegistry {
    continuations: BTreeMap<String, Arc<dyn Continuation>>,
}

impl std::fmt::Debug for DirectorRegistry {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("DirectorRegistry")
            .field("names", &self.continuations.keys().collect::<Vec<_>>())
            .finish()
    }
}

impl DirectorRegistry {
    pub fn register(
        &mut self,
        continuation: impl Continuation + 'static,
    ) -> Result<(), DirectorError> {
        let name = continuation.name().to_owned();
        validate_identifier(&name)?;
        if self.continuations.contains_key(&name) {
            return Err(DirectorError::Duplicate(name));
        }
        self.continuations.insert(name, Arc::new(continuation));
        Ok(())
    }

    #[must_use]
    pub fn contains(&self, name: &str) -> bool {
        self.continuations.contains_key(name)
    }

    fn resolve(&self, name: &str) -> Result<Arc<dyn Continuation>, DirectorError> {
        self.continuations
            .get(name)
            .cloned()
            .ok_or_else(|| DirectorError::Unknown(name.to_owned()))
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum DirectorEventKind {
    Push {
        frame: DirectorFrame,
    },
    Step {
        frame: DirectorFrame,
        decision: DirectorDecision,
    },
    Pop {
        director_id: DirectorId,
        outcome: DirectorDecision,
    },
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct DirectorEvent {
    pub director_id: DirectorId,
    pub kind: DirectorEventKind,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct DirectorStack {
    frames: Vec<DirectorFrame>,
    max_depth: usize,
}

impl Default for DirectorStack {
    fn default() -> Self {
        Self::new(1).expect("the default director depth is valid")
    }
}

impl DirectorStack {
    pub fn new(max_depth: usize) -> Result<Self, DirectorError> {
        if max_depth == 0 || max_depth > 256 {
            return Err(DirectorError::InvalidDepthLimit);
        }
        Ok(Self {
            frames: Vec::new(),
            max_depth,
        })
    }

    #[must_use]
    pub fn max_depth(&self) -> usize {
        self.max_depth
    }

    #[must_use]
    pub fn frames(&self) -> &[DirectorFrame] {
        &self.frames
    }

    #[must_use]
    pub fn top(&self) -> Option<&DirectorFrame> {
        self.frames.last()
    }

    pub fn push(&mut self, frame: DirectorFrame) -> Result<DirectorEvent, DirectorError> {
        frame.validate()?;
        if self.frames.len() >= self.max_depth {
            return Err(DirectorError::DepthExceeded);
        }
        if self.frames.iter().any(|entry| entry.id == frame.id) {
            return Err(DirectorError::DuplicateFrame(frame.id));
        }
        let event = DirectorEvent {
            director_id: frame.id.clone(),
            kind: DirectorEventKind::Push {
                frame: frame.clone(),
            },
        };
        self.frames.push(frame);
        Ok(event)
    }

    pub fn pop(&mut self, outcome: DirectorDecision) -> Result<DirectorEvent, DirectorError> {
        if !outcome.is_terminal() {
            return Err(DirectorError::InvalidPopOutcome);
        }
        let frame = self.frames.pop().ok_or(DirectorError::Empty)?;
        let event = DirectorEvent {
            director_id: frame.id.clone(),
            kind: DirectorEventKind::Pop {
                director_id: frame.id,
                outcome,
            },
        };
        Ok(event)
    }

    /// Resume the top frame through a registered adapter and apply the
    /// resulting decision. The returned event is sufficient to replay the
    /// exact stack transition without running the adapter again.
    pub fn step(
        &mut self,
        registry: &DirectorRegistry,
        context: &DirectorContext,
    ) -> Result<DirectorEvent, DirectorError> {
        let current = self.frames.last().cloned().ok_or(DirectorError::Empty)?;
        let continuation = registry.resolve(&current.name)?;
        if current.steps >= current.max_steps {
            return Err(DirectorError::StepLimitExceeded(current.id));
        }
        let decision = continuation.resume(&current, context)?;
        let mut advanced = current;
        advanced.steps = advanced.steps.saturating_add(1);
        let event = DirectorEvent {
            director_id: advanced.id.clone(),
            kind: DirectorEventKind::Step {
                frame: advanced.clone(),
                decision: decision.clone(),
            },
        };
        self.apply(&event)?;
        Ok(event)
    }

    /// Applies a journal event without invoking extension code.
    pub fn apply(&mut self, event: &DirectorEvent) -> Result<(), DirectorError> {
        let mut candidate = self.clone();
        candidate.apply_inner(event)?;
        *self = candidate;
        Ok(())
    }

    fn apply_inner(&mut self, event: &DirectorEvent) -> Result<(), DirectorError> {
        match &event.kind {
            DirectorEventKind::Push { frame } => {
                frame.validate()?;
                if frame.id != event.director_id {
                    return Err(DirectorError::MismatchedId);
                }
                if self.frames.len() >= self.max_depth {
                    return Err(DirectorError::DepthExceeded);
                }
                if self.frames.iter().any(|entry| entry.id == frame.id) {
                    return Err(DirectorError::DuplicateFrame(frame.id.clone()));
                }
                self.frames.push(frame.clone());
            }
            DirectorEventKind::Step { frame, decision } => {
                let top = self.frames.last_mut().ok_or(DirectorError::Empty)?;
                if top.id != event.director_id || top.id != frame.id {
                    return Err(DirectorError::MismatchedId);
                }
                if frame.steps != top.steps.saturating_add(1) || frame.steps > frame.max_steps {
                    return Err(DirectorError::InvalidStep(frame.id.clone()));
                }
                frame.validate()?;
                *top = frame.clone();
                self.apply_decision(decision)?;
            }
            DirectorEventKind::Pop {
                director_id,
                outcome,
            } => {
                if !outcome.is_terminal() {
                    return Err(DirectorError::InvalidPopOutcome);
                }
                let top = self.frames.pop().ok_or(DirectorError::Empty)?;
                if top.id != *director_id || top.id != event.director_id {
                    return Err(DirectorError::MismatchedId);
                }
            }
        }
        Ok(())
    }

    fn apply_decision(&mut self, decision: &DirectorDecision) -> Result<(), DirectorError> {
        match decision {
            DirectorDecision::Push { frame } => {
                frame.validate()?;
                if self.frames.len() >= self.max_depth {
                    return Err(DirectorError::DepthExceeded);
                }
                if self.frames.iter().any(|entry| entry.id == frame.id) {
                    return Err(DirectorError::DuplicateFrame(frame.id.clone()));
                }
                self.frames.push(frame.clone());
            }
            DirectorDecision::ContinueWithState { state, .. } => {
                validate_state(state)?;
                self.frames.last_mut().ok_or(DirectorError::Empty)?.state = state.clone();
            }
            DirectorDecision::Done { .. } | DirectorDecision::Fail { .. } => {
                self.frames.pop().ok_or(DirectorError::Empty)?;
            }
            DirectorDecision::Pass
            | DirectorDecision::Continue { .. }
            | DirectorDecision::Yield { .. } => {}
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Eq, PartialEq, thiserror::Error)]
pub enum DirectorError {
    #[error("director identifier is empty, oversized, or contains unsupported characters")]
    InvalidIdentifier,
    #[error("director {0} is already registered")]
    Duplicate(String),
    #[error("director {0} is not registered")]
    Unknown(String),
    #[error("director frame {0} is already on the stack")]
    DuplicateFrame(DirectorId),
    #[error("director stack is empty")]
    Empty,
    #[error("director stack depth limit is invalid")]
    InvalidDepthLimit,
    #[error("director stack depth limit exceeded")]
    DepthExceeded,
    #[error("director frame step limit is invalid")]
    InvalidStepLimit,
    #[error("director frame {0} exceeded its step limit")]
    StepLimitExceeded(DirectorId),
    #[error("director frame {0} has an invalid step sequence")]
    InvalidStep(DirectorId),
    #[error("director event identity does not match its frame")]
    MismatchedId,
    #[error("director pop outcome must be done or fail")]
    InvalidPopOutcome,
    #[error("director frame state could not be encoded: {0}")]
    InvalidState(String),
    #[error("director frame state is {0} bytes and exceeds the 1 MiB limit")]
    StateTooLarge(usize),
    #[error("director continuation failed: {0}")]
    Continuation(String),
}

impl DirectorFrame {
    fn validate(&self) -> Result<(), DirectorError> {
        validate_identifier(&self.name)?;
        validate_step_limit(self.max_steps)?;
        if self.steps > self.max_steps {
            return Err(DirectorError::InvalidStep(self.id.clone()));
        }
        validate_state(&self.state)
    }
}

fn validate_identifier(value: &str) -> Result<(), DirectorError> {
    if value.is_empty()
        || value.len() > 256
        || !value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'.' | b':'))
    {
        return Err(DirectorError::InvalidIdentifier);
    }
    Ok(())
}

fn validate_step_limit(max_steps: u64) -> Result<(), DirectorError> {
    if max_steps == 0 || max_steps > 1_000_000 {
        return Err(DirectorError::InvalidStepLimit);
    }
    Ok(())
}

fn validate_state(state: &Value) -> Result<(), DirectorError> {
    let bytes = serde_json::to_vec(state)
        .map_err(|error| DirectorError::InvalidState(error.to_string()))?;
    if bytes.len() > 1024 * 1024 {
        return Err(DirectorError::StateTooLarge(bytes.len()));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    struct ContinueThenDone;

    impl Continuation for ContinueThenDone {
        fn name(&self) -> &str {
            "continue_then_done"
        }

        fn resume(
            &self,
            frame: &DirectorFrame,
            _context: &DirectorContext,
        ) -> Result<DirectorDecision, DirectorError> {
            if frame.steps == 0 {
                Ok(DirectorDecision::Continue {
                    reason: "one more".into(),
                })
            } else {
                Ok(DirectorDecision::Done {
                    value: Some(Value::String("finished".into())),
                })
            }
        }
    }

    #[test]
    fn stack_replays_without_rerunning_continuation() {
        let mut registry = DirectorRegistry::default();
        registry.register(ContinueThenDone).unwrap();
        let frame = DirectorFrame::new(
            DirectorId::new("root").unwrap(),
            "continue_then_done",
            Value::Null,
            2,
        )
        .unwrap();
        let mut live = DirectorStack::new(4).unwrap();
        let push = live.push(frame).unwrap();
        let first = live.step(&registry, &DirectorContext::default()).unwrap();
        let second = live.step(&registry, &DirectorContext::default()).unwrap();

        let mut replay = DirectorStack::new(4).unwrap();
        replay.apply(&push).unwrap();
        replay.apply(&first).unwrap();
        replay.apply(&second).unwrap();
        assert!(replay.frames().is_empty());
        assert_eq!(live.frames(), replay.frames());
    }

    #[test]
    fn unknown_director_is_fail_closed() {
        let mut stack = DirectorStack::new(1).unwrap();
        stack
            .push(
                DirectorFrame::new(
                    DirectorId::new("missing").unwrap(),
                    "not_registered",
                    Value::Null,
                    1,
                )
                .unwrap(),
            )
            .unwrap();
        assert!(matches!(
            stack.step(&DirectorRegistry::default(), &DirectorContext::default()),
            Err(DirectorError::Unknown(_))
        ));
    }

    #[test]
    fn rejected_replay_event_does_not_advance_the_stack() {
        let mut stack = DirectorStack::new(1).unwrap();
        let frame = DirectorFrame::new(
            DirectorId::new("root").unwrap(),
            "continue_then_done",
            Value::Null,
            2,
        )
        .unwrap();
        stack.push(frame.clone()).unwrap();
        let before = stack.clone();
        let duplicate = DirectorEvent {
            director_id: frame.id.clone(),
            kind: DirectorEventKind::Push { frame },
        };
        assert!(stack.apply(&duplicate).is_err());
        assert_eq!(stack, before);
    }

    #[test]
    fn continuation_can_replace_replayable_frame_state() {
        let mut stack = DirectorStack::new(1).unwrap();
        let frame = DirectorFrame::new(
            DirectorId::new("root").unwrap(),
            "stateful",
            serde_json::json!({"step": 0}),
            2,
        )
        .unwrap();
        stack.push(frame.clone()).unwrap();
        stack
            .apply(&DirectorEvent {
                director_id: frame.id.clone(),
                kind: DirectorEventKind::Step {
                    frame: DirectorFrame { steps: 1, ..frame },
                    decision: DirectorDecision::ContinueWithState {
                        state: serde_json::json!({"step": 1}),
                        reason: "advance".into(),
                    },
                },
            })
            .unwrap();
        assert_eq!(stack.top().unwrap().state, serde_json::json!({"step": 1}));
    }
}

//! One bounded job lifecycle shared by tools, providers, and subagents.
//!
//! This is a state contract, not a process runner. The adapter that owns a
//! child process/container/remote request must translate KillRequested into
//! an actual kill and then append Killed. Keeping that distinction explicit
//! prevents a cooperative cancellation flag from being mistaken for a hard
//! termination guarantee.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const JOB_SCHEMA_V1: &str = "hsm.agent.job.v1";

#[derive(Clone, Debug, Deserialize, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize)]
pub struct JobId(String);

impl JobId {
    pub fn new(value: impl Into<String>) -> Result<Self, JobError> {
        let value = value.into();
        validate_identifier("job id", &value)?;
        Ok(Self(value))
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Display for JobId {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.0)
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct JobLimits {
    pub max_input_bytes: usize,
    pub max_output_bytes: usize,
    pub max_diagnostic_bytes: usize,
    pub timeout_ms: u64,
}

impl Default for JobLimits {
    fn default() -> Self {
        Self {
            max_input_bytes: 64 * 1024,
            max_output_bytes: 256 * 1024,
            max_diagnostic_bytes: 32 * 1024,
            timeout_ms: 5 * 60 * 1000,
        }
    }
}

impl JobLimits {
    pub fn validate(&self) -> Result<(), JobError> {
        if self.max_input_bytes == 0 || self.max_input_bytes > 16 * 1024 * 1024 {
            return Err(JobError::InvalidLimit {
                field: "max_input_bytes",
            });
        }
        if self.max_output_bytes == 0 || self.max_output_bytes > 64 * 1024 * 1024 {
            return Err(JobError::InvalidLimit {
                field: "max_output_bytes",
            });
        }
        if self.max_diagnostic_bytes == 0 || self.max_diagnostic_bytes > 16 * 1024 * 1024 {
            return Err(JobError::InvalidLimit {
                field: "max_diagnostic_bytes",
            });
        }
        if self.timeout_ms == 0 || self.timeout_ms > 24 * 60 * 60 * 1000 {
            return Err(JobError::InvalidLimit {
                field: "timeout_ms",
            });
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum JobState {
    Created,
    Running,
    CancelRequested,
    KillRequested,
    Completed,
    Failed,
    Cancelled,
    Killed,
    TimedOut,
}

impl JobState {
    #[must_use]
    pub const fn is_terminal(self) -> bool {
        matches!(
            self,
            Self::Completed | Self::Failed | Self::Cancelled | Self::Killed | Self::TimedOut
        )
    }

    #[must_use]
    pub const fn is_active(self) -> bool {
        !self.is_terminal()
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum JobTerminal {
    Completed { result: Value },
    Failed { error: String },
    Cancelled,
    Killed,
    TimedOut,
}

impl JobTerminal {
    #[must_use]
    pub const fn state(&self) -> JobState {
        match self {
            Self::Completed { .. } => JobState::Completed,
            Self::Failed { .. } => JobState::Failed,
            Self::Cancelled => JobState::Cancelled,
            Self::Killed => JobState::Killed,
            Self::TimedOut => JobState::TimedOut,
        }
    }
}

/// A lifecycle event that can be persisted in the session journal.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum JobEventKind {
    Created {
        job_kind: String,
        input_bytes: usize,
        limits: JobLimits,
    },
    Started,
    Output {
        chunk: String,
    },
    Diagnostic {
        level: String,
        message: String,
    },
    CancelRequested {
        reason: String,
    },
    KillRequested {
        reason: String,
    },
    Completed {
        result: Value,
    },
    Failed {
        error: String,
    },
    Cancelled,
    Killed,
    TimedOut,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct JobEvent {
    pub job_id: JobId,
    pub kind: JobEventKind,
}

impl JobEvent {
    #[must_use]
    pub fn created(
        job_id: JobId,
        job_kind: impl Into<String>,
        input_bytes: usize,
        limits: JobLimits,
    ) -> Self {
        Self {
            job_id,
            kind: JobEventKind::Created {
                job_kind: job_kind.into(),
                input_bytes,
                limits,
            },
        }
    }
}

/// UTF-8-safe bounded output. Once the limit is reached, the object retains a
/// preview and records truncation instead of allowing an unbounded buffer.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
pub struct BoundedOutput {
    text: String,
    bytes: usize,
    truncated: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct OutputAppend {
    pub accepted_bytes: usize,
    pub dropped_bytes: usize,
}

impl BoundedOutput {
    pub fn push(&mut self, chunk: &str, maximum: usize) -> OutputAppend {
        let before = self.bytes;
        if before >= maximum {
            self.truncated = self.truncated || !chunk.is_empty();
            return OutputAppend {
                accepted_bytes: 0,
                dropped_bytes: chunk.len(),
            };
        }
        let remaining = maximum - before;
        let mut accepted = chunk.len().min(remaining);
        while accepted > 0 && !chunk.is_char_boundary(accepted) {
            accepted -= 1;
        }
        self.text.push_str(&chunk[..accepted]);
        self.bytes += accepted;
        let dropped = chunk.len() - accepted;
        self.truncated = self.truncated || dropped > 0;
        OutputAppend {
            accepted_bytes: accepted,
            dropped_bytes: dropped,
        }
    }

    #[must_use]
    pub fn text(&self) -> &str {
        &self.text
    }

    #[must_use]
    pub const fn bytes(&self) -> usize {
        self.bytes
    }

    #[must_use]
    pub const fn truncated(&self) -> bool {
        self.truncated
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct JobRecord {
    pub schema: String,
    pub id: JobId,
    pub job_kind: String,
    pub limits: JobLimits,
    pub state: JobState,
    pub input_bytes: usize,
    pub output: BoundedOutput,
    pub diagnostics: Vec<String>,
    pub terminal: Option<JobTerminal>,
}

impl JobRecord {
    fn from_created(
        id: JobId,
        job_kind: String,
        input_bytes: usize,
        limits: JobLimits,
    ) -> Result<Self, JobError> {
        limits.validate()?;
        validate_identifier("job kind", &job_kind)?;
        if input_bytes > limits.max_input_bytes {
            return Err(JobError::InputTooLarge {
                bytes: input_bytes,
                limit: limits.max_input_bytes,
            });
        }
        Ok(Self {
            schema: JOB_SCHEMA_V1.to_owned(),
            id,
            job_kind,
            limits,
            state: JobState::Created,
            input_bytes,
            output: BoundedOutput::default(),
            diagnostics: Vec::new(),
            terminal: None,
        })
    }

    pub fn apply(&mut self, event: &JobEventKind) -> Result<(), JobError> {
        match event {
            JobEventKind::Created { .. } => Err(JobError::InvalidTransition {
                job: self.id.clone(),
                from: self.state,
                event: "created",
            }),
            JobEventKind::Started => {
                self.require_state(JobState::Created, "started")?;
                self.state = JobState::Running;
                Ok(())
            }
            JobEventKind::Output { chunk } => {
                self.require_state(JobState::Running, "output")?;
                self.output.push(chunk, self.limits.max_output_bytes);
                Ok(())
            }
            JobEventKind::Diagnostic { level, message } => {
                self.require_nonterminal("diagnostic")?;
                validate_identifier("diagnostic level", level)?;
                let encoded = format!("[{level}] {message}");
                let current: usize = self.diagnostics.iter().map(String::len).sum();
                if current.saturating_add(encoded.len()) > self.limits.max_diagnostic_bytes {
                    return Err(JobError::DiagnosticTooLarge {
                        bytes: current.saturating_add(encoded.len()),
                        limit: self.limits.max_diagnostic_bytes,
                    });
                }
                self.diagnostics.push(encoded);
                Ok(())
            }
            JobEventKind::CancelRequested { reason } => {
                validate_reason(reason)?;
                if !matches!(self.state, JobState::Created | JobState::Running) {
                    return Err(JobError::InvalidTransition {
                        job: self.id.clone(),
                        from: self.state,
                        event: "cancel_requested",
                    });
                }
                self.state = JobState::CancelRequested;
                Ok(())
            }
            JobEventKind::KillRequested { reason } => {
                validate_reason(reason)?;
                if !matches!(
                    self.state,
                    JobState::Created | JobState::Running | JobState::CancelRequested
                ) {
                    return Err(JobError::InvalidTransition {
                        job: self.id.clone(),
                        from: self.state,
                        event: "kill_requested",
                    });
                }
                self.state = JobState::KillRequested;
                Ok(())
            }
            JobEventKind::Completed { result } => {
                let bytes = serde_json::to_vec(result)
                    .map_err(|error| JobError::InvalidResult(error.to_string()))?
                    .len();
                if bytes > self.limits.max_output_bytes {
                    return Err(JobError::ResultTooLarge {
                        bytes,
                        limit: self.limits.max_output_bytes,
                    });
                }
                self.require_settle(JobState::Completed, "completed")?;
                self.terminal = Some(JobTerminal::Completed {
                    result: result.clone(),
                });
                Ok(())
            }
            JobEventKind::Failed { error } => {
                validate_reason(error)?;
                self.require_settle(JobState::Failed, "failed")?;
                self.terminal = Some(JobTerminal::Failed {
                    error: error.clone(),
                });
                Ok(())
            }
            JobEventKind::Cancelled => {
                if !matches!(self.state, JobState::Running | JobState::CancelRequested) {
                    return Err(JobError::InvalidTransition {
                        job: self.id.clone(),
                        from: self.state,
                        event: "cancelled",
                    });
                }
                self.state = JobState::Cancelled;
                self.terminal = Some(JobTerminal::Cancelled);
                Ok(())
            }
            JobEventKind::Killed => {
                self.require_requested(JobState::KillRequested, "killed")?;
                self.state = JobState::Killed;
                self.terminal = Some(JobTerminal::Killed);
                Ok(())
            }
            JobEventKind::TimedOut => {
                if !matches!(
                    self.state,
                    JobState::Created | JobState::Running | JobState::CancelRequested
                ) {
                    return Err(JobError::InvalidTransition {
                        job: self.id.clone(),
                        from: self.state,
                        event: "timed_out",
                    });
                }
                self.state = JobState::TimedOut;
                self.terminal = Some(JobTerminal::TimedOut);
                Ok(())
            }
        }
    }

    fn require_state(&self, expected: JobState, event: &'static str) -> Result<(), JobError> {
        if self.state != expected {
            return Err(JobError::InvalidTransition {
                job: self.id.clone(),
                from: self.state,
                event,
            });
        }
        Ok(())
    }

    fn require_nonterminal(&self, event: &'static str) -> Result<(), JobError> {
        if self.state.is_terminal() {
            return Err(JobError::InvalidTransition {
                job: self.id.clone(),
                from: self.state,
                event,
            });
        }
        Ok(())
    }

    fn require_requested(&self, requested: JobState, event: &'static str) -> Result<(), JobError> {
        if self.state != requested {
            return Err(JobError::InvalidTransition {
                job: self.id.clone(),
                from: self.state,
                event,
            });
        }
        Ok(())
    }

    fn require_settle(&mut self, terminal: JobState, event: &'static str) -> Result<(), JobError> {
        if self.state != JobState::Running {
            return Err(JobError::InvalidTransition {
                job: self.id.clone(),
                from: self.state,
                event,
            });
        }
        self.state = terminal;
        Ok(())
    }
}

/// Bounded registry and lifecycle controller for every job owned by one
/// session. It is intentionally synchronous so an async, threaded, or remote
/// host can use exactly the same transition contract.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct JobRegistry {
    max_active: usize,
    jobs: BTreeMap<JobId, JobRecord>,
}

impl Default for JobRegistry {
    fn default() -> Self {
        Self::new(1).expect("the default job limit is valid")
    }
}

impl JobRegistry {
    pub fn new(max_active: usize) -> Result<Self, JobError> {
        if max_active == 0 || max_active > 4096 {
            return Err(JobError::InvalidActiveLimit);
        }
        Ok(Self {
            max_active,
            jobs: BTreeMap::new(),
        })
    }

    #[must_use]
    pub fn max_active(&self) -> usize {
        self.max_active
    }

    #[must_use]
    pub fn get(&self, id: &JobId) -> Option<&JobRecord> {
        self.jobs.get(id)
    }

    pub fn iter(&self) -> impl Iterator<Item = (&JobId, &JobRecord)> {
        self.jobs.iter()
    }

    #[must_use]
    pub fn active_count(&self) -> usize {
        self.jobs
            .values()
            .filter(|job| job.state.is_active())
            .count()
    }

    pub fn start(
        &mut self,
        id: JobId,
        job_kind: impl Into<String>,
        input_bytes: usize,
        limits: JobLimits,
    ) -> Result<JobEvent, JobError> {
        if self.jobs.contains_key(&id) {
            return Err(JobError::Duplicate(id));
        }
        let active = self.active_count();
        if active >= self.max_active {
            return Err(JobError::ActiveLimit {
                active,
                limit: self.max_active,
            });
        }
        let job_kind = job_kind.into();
        validate_identifier("job kind", &job_kind)?;
        let record =
            JobRecord::from_created(id.clone(), job_kind.clone(), input_bytes, limits.clone())?;
        self.jobs.insert(id.clone(), record);
        Ok(JobEvent::created(id, job_kind, input_bytes, limits))
    }

    /// Applies a journal event. Replaying Created creates the record; every
    /// later event must refer to an existing job and obey its transition table.
    pub fn apply(&mut self, event: &JobEvent) -> Result<(), JobError> {
        let mut candidate = self.clone();
        candidate.apply_inner(event)?;
        *self = candidate;
        Ok(())
    }

    fn apply_inner(&mut self, event: &JobEvent) -> Result<(), JobError> {
        if let JobEventKind::Created {
            job_kind,
            input_bytes,
            limits,
        } = &event.kind
        {
            if self.jobs.contains_key(&event.job_id) {
                return Err(JobError::Duplicate(event.job_id.clone()));
            }
            let active = self.active_count();
            if active >= self.max_active {
                return Err(JobError::ActiveLimit {
                    active,
                    limit: self.max_active,
                });
            }
            let record = JobRecord::from_created(
                event.job_id.clone(),
                job_kind.clone(),
                *input_bytes,
                limits.clone(),
            )?;
            self.jobs.insert(event.job_id.clone(), record);
            return Ok(());
        }
        let record = self
            .jobs
            .get_mut(&event.job_id)
            .ok_or_else(|| JobError::Unknown(event.job_id.clone()))?;
        record.apply(&event.kind)
    }

    pub fn request_cancel(
        &mut self,
        id: &JobId,
        reason: impl Into<String>,
    ) -> Result<JobEvent, JobError> {
        let reason = reason.into();
        validate_reason(&reason)?;
        let record = self
            .jobs
            .get_mut(id)
            .ok_or_else(|| JobError::Unknown(id.clone()))?;
        let event = JobEvent {
            job_id: id.clone(),
            kind: JobEventKind::CancelRequested { reason },
        };
        record.apply(&event.kind)?;
        Ok(event)
    }

    /// Requests a hard kill. The caller must execute the kill at its owned
    /// process boundary and later append JobEventKind::Killed.
    pub fn request_kill(
        &mut self,
        id: &JobId,
        reason: impl Into<String>,
    ) -> Result<JobEvent, JobError> {
        let reason = reason.into();
        validate_reason(&reason)?;
        let record = self
            .jobs
            .get_mut(id)
            .ok_or_else(|| JobError::Unknown(id.clone()))?;
        let event = JobEvent {
            job_id: id.clone(),
            kind: JobEventKind::KillRequested { reason },
        };
        record.apply(&event.kind)?;
        Ok(event)
    }

    pub fn settle(&mut self, id: &JobId, terminal: JobTerminal) -> Result<JobEvent, JobError> {
        let event = JobEvent {
            job_id: id.clone(),
            kind: match terminal {
                JobTerminal::Completed { result } => JobEventKind::Completed { result },
                JobTerminal::Failed { error } => JobEventKind::Failed { error },
                JobTerminal::Cancelled => JobEventKind::Cancelled,
                JobTerminal::Killed => JobEventKind::Killed,
                JobTerminal::TimedOut => JobEventKind::TimedOut,
            },
        };
        self.apply(&event)?;
        Ok(event)
    }
}

#[derive(Clone, Debug, Eq, PartialEq, thiserror::Error)]
pub enum JobError {
    #[error("{field} must be a non-empty bounded identifier")]
    InvalidIdentifier { field: &'static str },
    #[error("job id {0} already exists")]
    Duplicate(JobId),
    #[error("job {0} is unknown")]
    Unknown(JobId),
    #[error("job active limit reached: {active}/{limit}")]
    ActiveLimit { active: usize, limit: usize },
    #[error("job active limit must be between 1 and 4096")]
    InvalidActiveLimit,
    #[error("job limit {field} is invalid")]
    InvalidLimit { field: &'static str },
    #[error("job input is {bytes} bytes; limit is {limit}")]
    InputTooLarge { bytes: usize, limit: usize },
    #[error("job diagnostics are {bytes} bytes; limit is {limit}")]
    DiagnosticTooLarge { bytes: usize, limit: usize },
    #[error("job reason or error is empty, oversized, or contains control characters")]
    InvalidReason,
    #[error("job result could not be encoded: {0}")]
    InvalidResult(String),
    #[error("job result is {bytes} bytes; limit is {limit}")]
    ResultTooLarge { bytes: usize, limit: usize },
    #[error("job {job} cannot apply {event} from state {from:?}")]
    InvalidTransition {
        job: JobId,
        from: JobState,
        event: &'static str,
    },
}

fn validate_identifier(field: &'static str, value: &str) -> Result<(), JobError> {
    if value.is_empty()
        || value.len() > 256
        || !value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'.' | b':'))
    {
        return Err(JobError::InvalidIdentifier { field });
    }
    Ok(())
}

fn validate_reason(value: &str) -> Result<(), JobError> {
    if value.is_empty() || value.len() > 16 * 1024 || value.chars().any(char::is_control) {
        return Err(JobError::InvalidReason);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(value: &str) -> JobId {
        JobId::new(value).expect("valid job id")
    }

    #[test]
    fn registry_enforces_output_bound_and_terminal_once() {
        let mut registry = JobRegistry::new(1).unwrap();
        let limits = JobLimits {
            max_output_bytes: 4,
            ..JobLimits::default()
        };
        let job = id("job-1");
        registry.start(job.clone(), "shell", 2, limits).unwrap();
        registry
            .apply(&JobEvent {
                job_id: job.clone(),
                kind: JobEventKind::Started,
            })
            .unwrap();
        registry
            .apply(&JobEvent {
                job_id: job.clone(),
                kind: JobEventKind::Output {
                    chunk: "ééé".into(),
                },
            })
            .unwrap();
        let record = registry.get(&job).unwrap();
        assert_eq!(record.output.text(), "éé");
        assert!(record.output.truncated());
        registry
            .settle(
                &job,
                JobTerminal::Completed {
                    result: Value::Null,
                },
            )
            .unwrap();
        assert!(registry
            .settle(
                &job,
                JobTerminal::Completed {
                    result: Value::Null
                }
            )
            .is_err());
    }

    #[test]
    fn cancellation_is_cooperative_and_kill_requires_hard_settlement() {
        let mut registry = JobRegistry::new(2).unwrap();
        let job = id("job-2");
        registry
            .start(job.clone(), "subagent", 0, JobLimits::default())
            .unwrap();
        registry
            .apply(&JobEvent {
                job_id: job.clone(),
                kind: JobEventKind::Started,
            })
            .unwrap();
        registry.request_cancel(&job, "operator").unwrap();
        assert!(registry.settle(&job, JobTerminal::Cancelled).is_ok());

        let killed = id("job-3");
        registry
            .start(killed.clone(), "remote", 0, JobLimits::default())
            .unwrap();
        registry
            .apply(&JobEvent {
                job_id: killed.clone(),
                kind: JobEventKind::Started,
            })
            .unwrap();
        registry.request_kill(&killed, "deadline").unwrap();
        assert!(registry.settle(&killed, JobTerminal::Killed).is_ok());
    }

    #[test]
    fn active_limit_refuses_before_side_effect() {
        let mut registry = JobRegistry::new(1).unwrap();
        registry
            .start(id("job-a"), "tool", 0, JobLimits::default())
            .unwrap();
        assert!(matches!(
            registry.start(id("job-b"), "tool", 0, JobLimits::default()),
            Err(JobError::ActiveLimit { .. })
        ));
    }

    #[test]
    fn repeated_cancel_and_kill_requests_are_refused() {
        let mut registry = JobRegistry::new(1).unwrap();
        let job = id("job-repeat");
        registry
            .start(job.clone(), "shell", 0, JobLimits::default())
            .unwrap();
        registry
            .apply(&JobEvent {
                job_id: job.clone(),
                kind: JobEventKind::Started,
            })
            .unwrap();
        registry.request_cancel(&job, "operator").unwrap();
        assert!(registry.request_cancel(&job, "operator").is_err());
        registry.request_kill(&job, "operator").unwrap();
        assert!(registry.request_kill(&job, "operator").is_err());
    }
}

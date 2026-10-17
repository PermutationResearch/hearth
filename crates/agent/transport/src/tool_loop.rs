//! Progress-aware tool-loop detection for one accepted model turn.
//!
//! The guard fingerprints canonical tool name/arguments before execution and
//! refuses repeated identical calls, short oscillating cycles, or repeated
//! failures before another external effect can run. Trusted policy may exempt
//! explicitly named progress tools; model arguments cannot create exemptions.

use std::collections::{BTreeSet, VecDeque};

use sha2::{Digest, Sha256};

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ToolLoopPolicy {
    pub max_identical_calls: usize,
    pub max_repeated_failures: usize,
    pub max_cycle_period: usize,
    pub max_cycle_repetitions: usize,
    pub exempt_tools: BTreeSet<String>,
}

impl Default for ToolLoopPolicy {
    fn default() -> Self {
        Self {
            max_identical_calls: 3,
            max_repeated_failures: 2,
            max_cycle_period: 4,
            max_cycle_repetitions: 3,
            exempt_tools: BTreeSet::new(),
        }
    }
}

pub struct ToolLoopGuard {
    policy: ToolLoopPolicy,
    history: VecDeque<ToolLoopObservation>,
}

#[derive(Clone, Debug)]
pub struct ToolLoopToken {
    call_fingerprint: String,
    exempt: bool,
}

#[derive(Clone, Debug)]
struct ToolLoopObservation {
    call_fingerprint: String,
    result_digest: String,
    success: bool,
}

impl ToolLoopGuard {
    pub fn new(policy: ToolLoopPolicy) -> Result<Self, ToolLoopError> {
        for (field, value) in [
            ("max_identical_calls", policy.max_identical_calls),
            ("max_repeated_failures", policy.max_repeated_failures),
            ("max_cycle_period", policy.max_cycle_period),
            ("max_cycle_repetitions", policy.max_cycle_repetitions),
        ] {
            if value == 0 {
                return Err(ToolLoopError::InvalidPolicy { field });
            }
        }
        Ok(Self {
            policy,
            history: VecDeque::new(),
        })
    }

    pub fn admit(&self, tool: &str, arguments: &str) -> Result<ToolLoopToken, ToolLoopError> {
        if self.policy.exempt_tools.contains(tool) {
            return Ok(ToolLoopToken {
                call_fingerprint: String::new(),
                exempt: true,
            });
        }
        let call_fingerprint = call_fingerprint(tool, arguments);
        let repeated_failures = self
            .history
            .iter()
            .rev()
            .take_while(|item| item.call_fingerprint == call_fingerprint && !item.success)
            .count();
        if repeated_failures >= self.policy.max_repeated_failures {
            return Err(ToolLoopError::RepeatedFailure);
        }
        if repeated_identical_results(&self.history, &call_fingerprint)
            >= self.policy.max_identical_calls
        {
            return Err(ToolLoopError::IdenticalCall);
        }
        if would_repeat_short_cycle(&self.history, &call_fingerprint, &self.policy) {
            return Err(ToolLoopError::OscillatingCycle);
        }
        Ok(ToolLoopToken {
            call_fingerprint,
            exempt: false,
        })
    }

    pub fn complete(&mut self, token: ToolLoopToken, success: bool, output: &str) {
        if token.exempt {
            return;
        }
        self.history.push_back(ToolLoopObservation {
            call_fingerprint: token.call_fingerprint,
            result_digest: content_digest(output),
            success,
        });
        let maximum = self
            .policy
            .max_cycle_period
            .saturating_mul(self.policy.max_cycle_repetitions)
            .max(self.policy.max_identical_calls)
            .max(self.policy.max_repeated_failures)
            .saturating_add(1);
        while self.history.len() > maximum {
            self.history.pop_front();
        }
    }
}

fn repeated_identical_results(
    history: &VecDeque<ToolLoopObservation>,
    candidate_call: &str,
) -> usize {
    let Some(latest) = history.back() else {
        return 0;
    };
    if latest.call_fingerprint != candidate_call {
        return 0;
    }
    history
        .iter()
        .rev()
        .take_while(|item| {
            item.call_fingerprint == candidate_call
                && item.result_digest == latest.result_digest
                && item.success == latest.success
        })
        .count()
}

fn call_fingerprint(tool: &str, arguments: &str) -> String {
    let canonical_arguments = serde_json::from_str::<serde_json::Value>(arguments)
        .ok()
        .and_then(|value| serde_json::to_vec(&value).ok())
        .unwrap_or_else(|| arguments.as_bytes().to_vec());
    let mut digest = Sha256::new();
    digest.update(tool.trim().as_bytes());
    digest.update([0]);
    digest.update(canonical_arguments);
    format!("sha256:{:x}", digest.finalize())
}

fn content_digest(output: &str) -> String {
    format!("sha256:{:x}", Sha256::digest(output.as_bytes()))
}

fn would_repeat_short_cycle(
    history: &VecDeque<ToolLoopObservation>,
    candidate: &str,
    policy: &ToolLoopPolicy,
) -> bool {
    for period in 2..=policy.max_cycle_period {
        let needed = period.saturating_mul(policy.max_cycle_repetitions);
        if history.len() < needed {
            continue;
        }
        let repeated = history.range(history.len() - needed..).collect::<Vec<_>>();
        let pattern = &repeated[..period];
        let repeated_without_progress = repeated.chunks_exact(period).all(|chunk| {
            chunk.iter().zip(pattern).all(|(actual, expected)| {
                actual.call_fingerprint == expected.call_fingerprint
                    && actual.result_digest == expected.result_digest
                    && actual.success == expected.success
            })
        });
        if repeated_without_progress && pattern[0].call_fingerprint == candidate {
            return true;
        }
    }
    false
}

#[derive(Clone, Debug, thiserror::Error, Eq, PartialEq)]
pub enum ToolLoopError {
    #[error("tool-loop policy `{field}` must be greater than zero")]
    InvalidPolicy { field: &'static str },
    #[error("tool loop detected: identical call repeated without progress")]
    IdenticalCall,
    #[error("tool loop detected: repeated failed call")]
    RepeatedFailure,
    #[error("tool loop detected: short oscillating call cycle")]
    OscillatingCycle,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn complete(guard: &mut ToolLoopGuard, tool: &str, args: &str, success: bool, output: &str) {
        let token = guard.admit(tool, args).expect("call admitted");
        guard.complete(token, success, output);
    }

    #[test]
    fn fourth_identical_call_is_refused_before_execution() {
        let mut guard = ToolLoopGuard::new(ToolLoopPolicy::default()).unwrap();
        for _ in 0..3 {
            complete(&mut guard, "read", r#"{"path":"a"}"#, true, "unchanged");
        }
        assert!(matches!(
            guard.admit("read", r#"{"path":"a"}"#),
            Err(ToolLoopError::IdenticalCall)
        ));
    }

    #[test]
    fn repeated_failure_has_a_stricter_ceiling() {
        let mut guard = ToolLoopGuard::new(ToolLoopPolicy::default()).unwrap();
        complete(&mut guard, "fetch", "{}", false, "timeout");
        complete(&mut guard, "fetch", "{}", false, "timeout");
        assert!(matches!(
            guard.admit("fetch", "{}"),
            Err(ToolLoopError::RepeatedFailure)
        ));
    }

    #[test]
    fn short_alternating_cycle_is_refused() {
        let mut guard = ToolLoopGuard::new(ToolLoopPolicy::default()).unwrap();
        for tool in ["a", "b", "a", "b", "a", "b"] {
            complete(&mut guard, tool, "{}", true, tool);
        }
        assert!(matches!(
            guard.admit("a", "{}"),
            Err(ToolLoopError::OscillatingCycle)
        ));
    }

    #[test]
    fn repeated_poll_calls_with_changing_results_are_allowed() {
        let mut guard = ToolLoopGuard::new(ToolLoopPolicy::default()).unwrap();
        for state in ["queued", "running", "almost", "done"] {
            complete(&mut guard, "poll", r#"{"job_id":"42"}"#, true, state);
        }
    }

    #[test]
    fn changed_success_state_counts_as_progress() {
        let mut guard = ToolLoopGuard::new(ToolLoopPolicy::default()).unwrap();
        complete(&mut guard, "poll", r#"{"job_id":"42"}"#, false, "pending");
        complete(&mut guard, "poll", r#"{"job_id":"42"}"#, true, "pending");
        complete(&mut guard, "poll", r#"{"job_id":"42"}"#, true, "pending");
        assert!(guard.admit("poll", r#"{"job_id":"42"}"#).is_ok());
    }

    #[test]
    fn changing_cycle_results_are_not_treated_as_no_progress() {
        let mut guard = ToolLoopGuard::new(ToolLoopPolicy::default()).unwrap();
        for (tool, output) in [
            ("a", "1"),
            ("b", "1"),
            ("a", "2"),
            ("b", "2"),
            ("a", "3"),
            ("b", "3"),
        ] {
            complete(&mut guard, tool, "{}", true, output);
        }
        assert!(guard.admit("a", "{}").is_ok());
    }

    #[test]
    fn trusted_exemption_does_not_consume_loop_history() {
        let mut policy = ToolLoopPolicy::default();
        policy.exempt_tools.insert("wait".to_owned());
        let mut guard = ToolLoopGuard::new(policy).unwrap();
        for _ in 0..20 {
            complete(&mut guard, "wait", "{}", true, "waiting");
        }
    }
}

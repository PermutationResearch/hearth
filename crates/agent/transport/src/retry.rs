//! Capability-gated retry middleware for provider attempts.
//!
//! ## Provenance (Apache-2.0 §4)
//!
//! Derived from nanocodex `crates/nanocodex-service/src/middleware/retry.rs`,
//! pinned at commit `81386c9885c96c91fba235d634e391b198e660f1`
//! (<https://github.com/gakonst/nanocodex>, `MIT OR Apache-2.0`,
//! Copyright (c) 2026 Nanocodex Contributors). Vendored reference source lives
//! at `third_party/nanocodex/`; see its `PROVENANCE.md`.
//!
//! **Modifications from upstream:**
//! - Retry eligibility is gated on [`RecoveryCapability`]. Upstream retries
//!   any advised failure because its replay has no external side effects;
//!   Company OS cannot assume that. An [`BoundaryOutcome::Ambiguous`] failure
//!   is retried only by an idempotency-and-retrieval-capable transport
//!   (which reuses the exact idempotency key); a reconcile-only transport
//!   fails closed instead of retrying. This binds the stack to the contract
//!   in `src/company_os/tool_cycle_resume.rs`.
//! - WASM sleep support is dropped; Company OS transports are native.
//!
//! Ported unchanged: the `tower::retry::Policy` shape, server-requested delay
//! taking precedence over local backoff, `prepare_retry` gating, and the
//! `retry_delay` exponential-backoff-with-jitter formula (verbatim, including
//! its 1 ms test base and deterministic seed).

use std::future::Future;
use std::pin::Pin;
use std::time::Duration;

use hearth_agent_core::AgentEventKind;
use serde::{Deserialize, Serialize};
use tower::retry::Policy;

use crate::attempt::{BoundaryOutcome, ChatResponse, ProviderAttempt, TransportError};

const MAX_SERVER_RETRY_DELAY: Duration = Duration::from_secs(120);

/// Recovery capability attested for a transport by trusted configuration.
///
/// Mirrors `ProviderRecoveryCapability` in
/// `src/company_os/tool_cycle_resume.rs` with identical serde names, so the
/// monolith can map between the two losslessly. It is duplicated rather than
/// imported because crate dependencies point monolith → crates, never back.
/// Capability must come from provider configuration — never from a model or
/// tool argument.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecoveryCapability {
    /// The transport cannot prove the outcome of an ambiguous request.
    /// Ambiguous failures fail closed for reconciliation.
    ReconcileOnly,
    /// The transport submits under the private idempotency key and can
    /// retrieve or deduplicate an ambiguous prior request, so retrying an
    /// ambiguous failure cannot duplicate the side effect.
    IdempotencyAndRetrieval,
}

type RetryFuture = Pin<Box<dyn Future<Output = ()> + Send>>;

/// Retry policy for one transport, parameterized by its attested capability.
#[derive(Clone, Copy, Debug)]
pub struct ProviderRetryPolicy {
    capability: RecoveryCapability,
}

impl ProviderRetryPolicy {
    #[must_use]
    pub const fn new(capability: RecoveryCapability) -> Self {
        Self { capability }
    }

    /// Whether this policy may retry a failure with the given boundary
    /// outcome. Pure so the gate itself is directly testable.
    #[must_use]
    pub const fn may_retry(&self, boundary: BoundaryOutcome) -> bool {
        match boundary {
            BoundaryOutcome::NotDispatched => true,
            BoundaryOutcome::ProviderRejected { permanent } => !permanent,
            BoundaryOutcome::Ambiguous => {
                matches!(self.capability, RecoveryCapability::IdempotencyAndRetrieval)
            }
        }
    }
}

impl Policy<ProviderAttempt, ChatResponse, TransportError> for ProviderRetryPolicy {
    type Future = RetryFuture;

    fn retry(
        &mut self,
        request: &mut ProviderAttempt,
        result: &mut Result<ChatResponse, TransportError>,
    ) -> Option<Self::Future> {
        let failure = result.as_ref().err()?;
        if !self.may_retry(failure.boundary) {
            return None;
        }
        if request.attempt >= request.max_attempts {
            return None;
        }
        let delay = failure
            .server_delay
            .map(|delay| delay.min(MAX_SERVER_RETRY_DELAY))
            .unwrap_or_else(|| retry_delay(request.attempt));
        // Emission failure is a payload-serialization bug, not a transport
        // failure; it must not convert a retryable error into a terminal one.
        drop(
            request
                .events
                .emit_lazy(AgentEventKind::ModelAttemptRetrying, || {
                    serde_json::json!({
                        "attempt": request.attempt,
                        "next_attempt": request.attempt + 1,
                        "max_attempts": request.max_attempts,
                        "delay_ms": u64::try_from(delay.as_millis()).unwrap_or(u64::MAX),
                        "server_requested_delay": failure.server_delay.is_some(),
                        "idempotency_key_reused": true,
                        "error": failure.message,
                    })
                }),
        );
        if !request.prepare_retry() {
            return None;
        }
        Some(Box::pin(tokio::time::sleep(delay)))
    }

    fn clone_request(&mut self, request: &ProviderAttempt) -> Option<ProviderAttempt> {
        // The clone carries the same idempotency key; reuse-on-retry is a
        // journal-contract requirement, not an optimization.
        Some(request.clone())
    }
}

/// Exponential backoff with deterministic jitter, ported verbatim from
/// upstream (sans the per-call-index seed term, which we do not track yet).
fn retry_delay(attempt: u32) -> Duration {
    let base_ms = if cfg!(test) { 1 } else { 200 };
    let exponent = attempt.saturating_sub(1).min(4);
    let raw_ms = base_ms * 2_u64.pow(exponent);
    let seed = u64::from(attempt) * 17;
    let jitter_percent = 90 + seed % 21;
    Duration::from_millis(raw_ms * jitter_percent / 100)
}

#[cfg(test)]
mod tests {
    use super::{
        retry_delay, BoundaryOutcome, ProviderRetryPolicy, RecoveryCapability,
        MAX_SERVER_RETRY_DELAY,
    };

    #[test]
    fn local_retry_delay_is_bounded_and_exponential() {
        let first = retry_delay(1);
        let second = retry_delay(2);
        assert!(first.as_millis() <= 2);
        assert!(second > first);
    }

    #[test]
    fn reconcile_only_may_never_retry_ambiguous_failures() {
        let policy = ProviderRetryPolicy::new(RecoveryCapability::ReconcileOnly);
        assert!(policy.may_retry(BoundaryOutcome::NotDispatched));
        assert!(policy.may_retry(BoundaryOutcome::ProviderRejected { permanent: false }));
        assert!(!policy.may_retry(BoundaryOutcome::ProviderRejected { permanent: true }));
        assert!(!policy.may_retry(BoundaryOutcome::Ambiguous));
    }

    #[test]
    fn idempotency_and_retrieval_may_retry_ambiguous_failures() {
        let policy = ProviderRetryPolicy::new(RecoveryCapability::IdempotencyAndRetrieval);
        assert!(policy.may_retry(BoundaryOutcome::Ambiguous));
        // Permanent rejections stay non-retryable regardless of capability.
        assert!(!policy.may_retry(BoundaryOutcome::ProviderRejected { permanent: true }));
    }

    #[test]
    fn capability_serde_names_match_the_monolith_contract() {
        // tool_cycle_resume::ProviderRecoveryCapability uses these exact
        // names; lossless mapping depends on them.
        assert_eq!(
            serde_json::to_string(&RecoveryCapability::ReconcileOnly).unwrap(),
            "\"reconcile_only\""
        );
        assert_eq!(
            serde_json::to_string(&RecoveryCapability::IdempotencyAndRetrieval).unwrap(),
            "\"idempotency_and_retrieval\""
        );
    }

    #[test]
    fn server_retry_delay_has_a_finite_ceiling() {
        assert_eq!(MAX_SERVER_RETRY_DELAY, std::time::Duration::from_secs(120));
    }
}

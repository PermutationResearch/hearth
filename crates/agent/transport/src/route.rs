//! Ordered provider routing with explicit reversion and per-provider permits.
//!
//! The router is deliberately transport-neutral. It owns only the stable
//! provider order, the cross-request reversion state, and local concurrency
//! permits. Provider adapters still classify failures and the Company OS
//! admission layer remains the authority that selects the immutable policy.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use serde::{Deserialize, Serialize};
use tokio::sync::{Mutex, OwnedSemaphorePermit, Semaphore};

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ReversionPolicy {
    /// Every logical request begins at the first eligible provider.
    #[default]
    NextRequest,
    /// A successful fallback becomes the first candidate for later requests.
    Sticky,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ProviderRoutePolicy {
    pub reversion: ReversionPolicy,
    pub default_max_concurrency: usize,
    pub provider_max_concurrency: BTreeMap<String, usize>,
}

impl Default for ProviderRoutePolicy {
    fn default() -> Self {
        Self {
            reversion: ReversionPolicy::NextRequest,
            default_max_concurrency: 8,
            provider_max_concurrency: BTreeMap::new(),
        }
    }
}

#[derive(Clone)]
pub struct ProviderRouter {
    labels: Arc<Vec<String>>,
    policy: ProviderRoutePolicy,
    preferred: Arc<Mutex<Option<usize>>>,
    permits: Arc<BTreeMap<String, Arc<Semaphore>>>,
}

impl ProviderRouter {
    pub fn new(
        labels: impl IntoIterator<Item = impl Into<String>>,
        policy: ProviderRoutePolicy,
    ) -> Result<Self, ProviderRouteError> {
        let labels = labels.into_iter().map(Into::into).collect::<Vec<String>>();
        if labels.is_empty() {
            return Err(ProviderRouteError::EmptyRoute);
        }
        validate_concurrency("default", policy.default_max_concurrency)?;
        for (provider, value) in &policy.provider_max_concurrency {
            validate_concurrency(provider, *value)?;
        }

        let mut permits = BTreeMap::new();
        for label in &labels {
            let maximum = policy
                .provider_max_concurrency
                .get(label)
                .copied()
                .unwrap_or(policy.default_max_concurrency);
            permits
                .entry(label.clone())
                .or_insert_with(|| Arc::new(Semaphore::new(maximum)));
        }

        Ok(Self {
            labels: Arc::new(labels),
            policy,
            preferred: Arc::new(Mutex::new(None)),
            permits: Arc::new(permits),
        })
    }

    pub async fn plan(&self, eligible: &[usize]) -> Result<Vec<usize>, ProviderRouteError> {
        let mut seen = BTreeSet::new();
        let mut plan = Vec::with_capacity(eligible.len());
        for index in eligible.iter().copied() {
            self.label(index)?;
            if seen.insert(index) {
                plan.push(index);
            }
        }
        if self.policy.reversion != ReversionPolicy::Sticky {
            return Ok(plan);
        }
        let preferred = *self.preferred.lock().await;
        if let Some(position) =
            preferred.and_then(|index| plan.iter().position(|item| *item == index))
        {
            plan.rotate_left(position);
        }
        Ok(plan)
    }

    pub async fn record_success(&self, index: usize) -> Result<(), ProviderRouteError> {
        self.label(index)?;
        if self.policy.reversion == ReversionPolicy::Sticky {
            *self.preferred.lock().await = Some(index);
        }
        Ok(())
    }

    pub async fn acquire(&self, index: usize) -> Result<OwnedSemaphorePermit, ProviderRouteError> {
        let provider = self.label(index)?.to_owned();
        let permit = self
            .permits
            .get(&provider)
            .expect("constructor creates a permit pool for every provider")
            .clone()
            .acquire_owned()
            .await
            .map_err(|_| ProviderRouteError::PermitClosed { provider })?;
        Ok(permit)
    }

    #[must_use]
    pub fn policy(&self) -> &ProviderRoutePolicy {
        &self.policy
    }

    fn label(&self, index: usize) -> Result<&str, ProviderRouteError> {
        self.labels
            .get(index)
            .map(String::as_str)
            .ok_or(ProviderRouteError::InvalidIndex {
                index,
                len: self.labels.len(),
            })
    }
}

fn validate_concurrency(provider: &str, value: usize) -> Result<(), ProviderRouteError> {
    if !(1..=1024).contains(&value) {
        return Err(ProviderRouteError::InvalidConcurrency {
            provider: provider.to_owned(),
            value,
        });
    }
    Ok(())
}

#[derive(Clone, Debug, thiserror::Error, Eq, PartialEq)]
pub enum ProviderRouteError {
    #[error("provider route requires at least one provider")]
    EmptyRoute,
    #[error("provider concurrency for `{provider}` must be between 1 and 1024 (got {value})")]
    InvalidConcurrency { provider: String, value: usize },
    #[error("provider route index {index} is outside the configured route of {len} providers")]
    InvalidIndex { index: usize, len: usize },
    #[error("provider permit semaphore was closed for `{provider}`")]
    PermitClosed { provider: String },
}

#[cfg(test)]
mod tests {
    use super::*;

    fn router(reversion: ReversionPolicy) -> ProviderRouter {
        ProviderRouter::new(
            ["primary", "fallback", "last"],
            ProviderRoutePolicy {
                reversion,
                ..ProviderRoutePolicy::default()
            },
        )
        .expect("valid route")
    }

    #[tokio::test]
    async fn next_request_explicitly_reverts_to_primary() {
        let router = router(ReversionPolicy::NextRequest);
        router.record_success(1).await.expect("record fallback");
        assert_eq!(router.plan(&[0, 1, 2]).await.unwrap(), vec![0, 1, 2]);
    }

    #[tokio::test]
    async fn sticky_reversion_starts_at_the_last_successful_fallback() {
        let router = router(ReversionPolicy::Sticky);
        router.record_success(1).await.expect("record fallback");
        assert_eq!(router.plan(&[0, 1, 2]).await.unwrap(), vec![1, 2, 0]);
    }

    #[tokio::test]
    async fn governed_selection_is_a_narrowing_filter_not_a_new_order() {
        let router = router(ReversionPolicy::Sticky);
        router.record_success(1).await.expect("record fallback");
        assert_eq!(router.plan(&[0, 2]).await.unwrap(), vec![0, 2]);
    }

    #[tokio::test]
    async fn duplicate_slots_share_one_provider_concurrency_ceiling() {
        let router = ProviderRouter::new(
            ["same", "same"],
            ProviderRoutePolicy {
                default_max_concurrency: 1,
                ..ProviderRoutePolicy::default()
            },
        )
        .unwrap();
        let first = router.acquire(0).await.unwrap();
        let second =
            tokio::time::timeout(std::time::Duration::from_millis(10), router.acquire(1)).await;
        assert!(
            second.is_err(),
            "duplicate slots must share the same permit pool"
        );
        drop(first);
        let _permit = router.acquire(1).await.unwrap();
    }

    #[test]
    fn invalid_or_empty_routes_fail_closed() {
        let empty = ProviderRouter::new(Vec::<String>::new(), ProviderRoutePolicy::default());
        assert!(matches!(empty, Err(ProviderRouteError::EmptyRoute)));

        let invalid = ProviderRouter::new(
            ["primary"],
            ProviderRoutePolicy {
                default_max_concurrency: 0,
                ..ProviderRoutePolicy::default()
            },
        );
        assert!(matches!(
            invalid,
            Err(ProviderRouteError::InvalidConcurrency { .. })
        ));
    }
}

//! Upstream sync ([plan](../../../../docs/plans/upstream-sync.md)): a person's
//! standing grant merges one public upstream ref into one thread's repository
//! branch, only when it merges cleanly and the grant's checks pass, and
//! publishes only at the head the merge was prepared on.
//!
//! - **Postgres decides.** A merge runs only under an active grant, on its
//!   schedule or at its person's request. No agent decides to merge.
//! - **Fetching is evidence.** The control plane fetches into its own mirror;
//!   the person's branch receives the upstream commit as a digest-checked
//!   bundle, which moves no branch.
//! - **The commit point is fleet integration's verified publication** at the
//!   recorded head. A lost reply is reconciled, never replayed.
pub mod driver;
pub mod fetch;
pub mod http;
pub mod store;
pub mod supervisor;

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use serde::Deserialize;

use crate::{Error, Result};

/// Operator settings: `[upstream]` in the control-plane configuration.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Settings {
    /// Hosts an upstream URL may name, compared exactly (for example
    /// `github.com`). An empty list allows none.
    pub hosts: Vec<String>,
    /// The most a grant's mirror may hold after a fetch.
    #[serde(default = "default_mirror_bytes")]
    pub max_mirror_bytes: u64,
    #[serde(default = "default_fetch_secs")]
    pub fetch_timeout_secs: u64,
    #[serde(default = "default_tick_secs")]
    pub tick_secs: u64,
}

fn default_mirror_bytes() -> u64 {
    2 * 1024 * 1024 * 1024
}
fn default_fetch_secs() -> u64 {
    600
}
fn default_tick_secs() -> u64 {
    60
}

/// The configured subsystem: grant/sync records and the control-plane mirror.
pub struct Upstream {
    pub store: store::UpstreamStore,
    pub fetcher: fetch::Fetcher,
    pub tick: Duration,
}

impl Upstream {
    pub fn new(
        pool: deadpool_postgres::Pool,
        settings: Settings,
        state_dir: PathBuf,
    ) -> Result<Arc<Self>> {
        for host in &settings.hosts {
            if host.is_empty()
                || host.len() > 253
                || !host
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'.' || b == b'-')
            {
                return Err(Error::Invalid(format!(
                    "upstream host {host:?} must be a lowercase DNS name"
                )));
            }
        }
        if settings.max_mirror_bytes == 0 || settings.fetch_timeout_secs == 0 {
            return Err(Error::Invalid(
                "upstream mirror and fetch bounds must be positive".into(),
            ));
        }
        let fetcher = fetch::Fetcher::new(
            state_dir.join("upstream"),
            settings.hosts.clone(),
            settings.max_mirror_bytes,
            Duration::from_secs(settings.fetch_timeout_secs),
        );
        Ok(Arc::new(Self {
            store: store::UpstreamStore::new(pool, settings.hosts),
            fetcher,
            tick: Duration::from_secs(settings.tick_secs.max(1)),
        }))
    }
}

/// Where a sync stands. A settled sync never changes again (migration 66).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SyncState {
    Pending,
    Fetching,
    Merging,
    Verifying,
    Publishing,
    Published,
    UpToDate,
    Conflict,
    CheckFailed,
    Failed,
    Uncertain,
    Skipped,
}

impl SyncState {
    pub fn as_str(self) -> &'static str {
        match self {
            SyncState::Pending => "pending",
            SyncState::Fetching => "fetching",
            SyncState::Merging => "merging",
            SyncState::Verifying => "verifying",
            SyncState::Publishing => "publishing",
            SyncState::Published => "published",
            SyncState::UpToDate => "up_to_date",
            SyncState::Conflict => "conflict",
            SyncState::CheckFailed => "check_failed",
            SyncState::Failed => "failed",
            SyncState::Uncertain => "uncertain",
            SyncState::Skipped => "skipped",
        }
    }
    pub fn settled(self) -> bool {
        !matches!(
            self,
            SyncState::Pending
                | SyncState::Fetching
                | SyncState::Merging
                | SyncState::Verifying
                | SyncState::Publishing
        )
    }
}

/// A validated public upstream URL: `https://<allowed host>/<path>`, with no
/// credentials, port, query or fragment.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UpstreamUrl(String);

impl UpstreamUrl {
    pub fn parse(raw: &str, hosts: &[String]) -> Result<Self> {
        let invalid = || {
            Error::Invalid(
                "an upstream is https://<allowed host>/<path> with no credentials, port, query or fragment"
                    .into(),
            )
        };
        let rest = raw.strip_prefix("https://").ok_or_else(invalid)?;
        let (host, path) = rest.split_once('/').ok_or_else(invalid)?;
        if raw.len() > 2048
            || path.is_empty()
            || raw.chars().any(|c| c.is_control() || c.is_whitespace())
            || raw.contains(['@', '?', '#', '\\'])
            || host.contains(':')
            || path.split('/').any(|part| part == "..")
        {
            return Err(invalid());
        }
        if !hosts.iter().any(|allowed| allowed == host) {
            return Err(Error::Denied(format!(
                "upstream host {host:?} is not on this control plane's allowlist"
            )));
        }
        Ok(Self(raw.to_owned()))
    }
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// The upstream ref a grant follows: one branch, one tag, or the highest tag
/// (by version order) matching one `*` pattern.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UpstreamRef {
    Branch(String),
    Tag(String),
    TagPattern(String),
}

impl UpstreamRef {
    pub fn parse(raw: &str) -> Result<Self> {
        let invalid = || {
            Error::Invalid(
                "an upstream ref is refs/heads/<name>, refs/tags/<name> or refs/tags/<pattern with one *>"
                    .into(),
            )
        };
        let name_ok = |name: &str, glob: bool| {
            !name.is_empty()
                && name.len() <= 200
                && !name.starts_with(['/', '.', '-'])
                && !name.ends_with(['/', '.'])
                && !name.ends_with(".lock")
                && !name.contains("..")
                && !name.contains("//")
                && !name.contains("@{")
                && name.bytes().all(|b| {
                    b.is_ascii_alphanumeric()
                        || matches!(b, b'.' | b'_' | b'-' | b'/' | b'+')
                        || (glob && b == b'*')
                })
                && (!glob || name.matches('*').count() == 1)
        };
        if let Some(name) = raw.strip_prefix("refs/heads/") {
            return name_ok(name, false)
                .then(|| UpstreamRef::Branch(raw.to_owned()))
                .ok_or_else(invalid);
        }
        if let Some(name) = raw.strip_prefix("refs/tags/") {
            if name.contains('*') {
                return name_ok(name, true)
                    .then(|| UpstreamRef::TagPattern(raw.to_owned()))
                    .ok_or_else(invalid);
            }
            return name_ok(name, false)
                .then(|| UpstreamRef::Tag(raw.to_owned()))
                .ok_or_else(invalid);
        }
        Err(invalid())
    }
    pub fn as_str(&self) -> &str {
        match self {
            UpstreamRef::Branch(r) | UpstreamRef::Tag(r) | UpstreamRef::TagPattern(r) => r,
        }
    }
}

/// A complete lowercase Git object id (SHA-1 or SHA-256).
pub(crate) fn object_id(value: &str) -> Result<()> {
    if !matches!(value.len(), 40 | 64)
        || !value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        return Err(Error::Invalid(
            "expected a complete lowercase Git object id".into(),
        ));
    }
    Ok(())
}

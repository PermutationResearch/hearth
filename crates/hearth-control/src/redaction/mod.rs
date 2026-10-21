//! Historical redaction (docs/plans/historical-redaction.md).
//!
//! Slice 1 (here): the one way to redact a journal payload. A journal link
//! covers the payload's digest (migration 34), so `redact_thread_event` may
//! replace a payload while the chain still holds; it records the redaction
//! and an audit row, which `integrity::verify` checks. The serving role may
//! call that function but cannot change the journal or write a record itself.
//!
//! Slice 2: the rule database ([`rules`]) and the profiles that choose which
//! rules a run applies ([`profiles`]).
//!
//! Slice 3: the stores besides the journal ([`stores`]), each redacted only
//! through `redact_stored` (migration 37), and the scanner ([`scan`]) that
//! redacts a thread's journal and memory together, then its other stores.
//!
//! Slice 4: runs of a profile over everything stored, cut into shards that
//! leased workers in every control plane do ([`runs`], migration 39).
//!
//! Slice 5: what the admin API serves ([`admin`]).

pub mod admin;
pub mod profiles;
pub mod rules;
pub mod runs;
pub mod scan;
pub mod stores;

use std::collections::BTreeMap;

use serde_json::Value;
use sha2::{Digest, Sha256};
use tokio_postgres::GenericClient;
use uuid::Uuid;

use crate::{Error, Result};

/// What one redaction of a journal event did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// The payload was replaced and the redaction recorded.
    Applied,
    /// The payload is no longer the one scanned: scan it again.
    Stale,
    /// The replacement is the payload as it is: nothing to record.
    Unchanged,
    /// The thread is running: try again once it is not.
    Busy,
}

/// A journal event's payload as stored, and the SHA-256 of its text as
/// PostgreSQL writes it (the digest a redaction must name). `None` when the
/// thread has no such event.
pub async fn read_event(
    client: &impl GenericClient,
    thread: Uuid,
    seq: i64,
) -> Result<Option<(Value, [u8; 32])>> {
    let row = client
        .query_opt(
            "SELECT payload, payload::text FROM thread_events WHERE thread_id = $1 AND seq = $2",
            &[&thread, &seq],
        )
        .await?;
    Ok(row.map(|r| {
        let digest: [u8; 32] = Sha256::digest(r.get::<_, &str>(1).as_bytes()).into();
        (r.get(0), digest)
    }))
}

/// Replace the payload of `thread`'s event `seq` with `payload`, if it still
/// hashes to `expected` and the thread is not running. `findings` counts what
/// was found per rule id, never the text found. Each applied redaction is a
/// `thread_event_redactions` row and a `redaction.applied` audit row.
#[allow(clippy::too_many_arguments)]
pub async fn redact_event(
    client: &impl GenericClient,
    thread: Uuid,
    seq: i64,
    expected: &[u8; 32],
    payload: &Value,
    profile: Uuid,
    run: Uuid,
    findings: &BTreeMap<String, u64>,
) -> Result<Outcome> {
    let findings = serde_json::to_value(findings)
        .map_err(|e| Error::Internal(format!("redaction findings: {e}")))?;
    let row = client
        .query_one(
            "SELECT redact_thread_event($1, $2, $3, $4, $5, $6, $7)",
            &[
                &thread,
                &seq,
                &expected.as_slice(),
                payload,
                &profile,
                &run,
                &findings,
            ],
        )
        .await
        .map_err(|e| match e.as_db_error() {
            // The function's own refusals (no such event, a changed shape).
            Some(db) if db.code() == &tokio_postgres::error::SqlState::RAISE_EXCEPTION => {
                Error::Invalid(db.message().to_owned())
            }
            _ => e.into(),
        })?;
    match row.get::<_, &str>(0) {
        "applied" => Ok(Outcome::Applied),
        "stale" => Ok(Outcome::Stale),
        "unchanged" => Ok(Outcome::Unchanged),
        "busy" => Ok(Outcome::Busy),
        other => Err(Error::Internal(format!(
            "redact_thread_event returned {other:?}"
        ))),
    }
}

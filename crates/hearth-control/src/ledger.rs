//! The token ledger: one `model_calls` row per model call, written before
//! the call and finished once (the table's trigger enforces both). A row
//! left unfinished when ownership expires is marked `abandoned`, not retried.
//! Late measured usage is appended to the journal and exposed through
//! `model_calls_accounted`; the original outcome is never rewritten.

use uuid::Uuid;

use crate::Result;
use crate::db::GenericClient;
use crate::models::Usage;

/// Who and what a call is for.
#[derive(Clone, Copy, Debug)]
pub struct CallFor<'a> {
    pub thread: Uuid,
    pub team: Uuid,
    pub machine: Uuid,
    pub user: Uuid,
    /// `turn` or `compress`.
    pub purpose: &'a str,
    pub model: &'a str,
    /// The control plane instance making the call.
    pub owner: &'a str,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Ok,
    Error,
    Cancelled,
}

impl Outcome {
    fn as_str(self) -> &'static str {
        match self {
            Outcome::Ok => "ok",
            Outcome::Error => "error",
            Outcome::Cancelled => "cancelled",
        }
    }
}

pub async fn start(client: &impl GenericClient, call: CallFor<'_>) -> Result<i64> {
    let row = client
        .query_one(
            "INSERT INTO model_calls (thread_id, team_id, machine_id, user_id, purpose, model, owner)
             VALUES ($1, $2, $3, $4, $5, $6, $7) RETURNING id",
            &[
                &call.thread,
                &call.team,
                &call.machine,
                &call.user,
                &call.purpose,
                &call.model,
                &call.owner,
            ],
        )
        .await?;
    Ok(row.get(0))
}

/// Start a call at an admission instant already obtained from PostgreSQL.
/// Gateway budgets and their reservations use this same instant and UTC month.
pub async fn start_at(
    client: &impl GenericClient,
    call: CallFor<'_>,
    admitted_at: std::time::SystemTime,
) -> Result<i64> {
    let row = client
        .query_one(
            "INSERT INTO model_calls (thread_id, team_id, machine_id, user_id, purpose, model, owner, started_at)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8) RETURNING id",
            &[
                &call.thread, &call.team, &call.machine, &call.user, &call.purpose,
                &call.model, &call.owner, &admitted_at,
            ],
        )
        .await?;
    Ok(row.get(0))
}

/// Settle a call with no first-delta measurement. Kept as the stable entry
/// point for callers that never see provider stream timing.
pub async fn finish(
    client: &impl GenericClient,
    id: i64,
    outcome: Outcome,
    usage: Option<&Usage>,
    error: Option<&str>,
) -> Result<()> {
    finish_with_first_delta(client, id, outcome, usage, error, None).await
}

pub async fn finish_with_first_delta(
    client: &impl GenericClient,
    id: i64,
    outcome: Outcome,
    usage: Option<&Usage>,
    error: Option<&str>,
    first_delta_ms: Option<u64>,
) -> Result<()> {
    client
        .execute(
            "UPDATE model_calls SET outcome = $2, finished_at = clock_timestamp(),
                    input_tokens = $3, output_tokens = $4, cache_read_tokens = $5,
                    cache_write_tokens = $6, cost_micros = $7, error = $8,
                    first_delta_ms = $9
              WHERE id = $1",
            &[
                &id,
                &outcome.as_str(),
                &usage.and_then(|u| u.input_tokens),
                &usage.and_then(|u| u.output_tokens),
                &usage.and_then(|u| u.cache_read_tokens),
                &usage.and_then(|u| u.cache_write_tokens),
                &usage.and_then(|u| u.cost_micros),
                &error,
                &first_delta_ms.map(|ms| ms as i64),
            ],
        )
        .await?;
    Ok(())
}

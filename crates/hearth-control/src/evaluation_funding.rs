//! Durable grants for isolated evaluations, with reservation before dispatch.
//!
//! This accounting is opt-in. It never supplies a credential or chooses a
//! fallback model. The model layer must provide an operator-trusted full-call
//! token bound and settle only complete, normalized provider measurements.

use deadpool_postgres::Pool;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::db::GenericClient;
use crate::models::Usage;
use crate::{Error, Result};

/// The largest whole-pilot grant accepted by this evaluation path.
pub const MAX_TOKENS: i64 = 500_000;
/// The largest lifetime allowance for one evaluation thread.
pub const MAX_THREAD_TOKENS: i64 = 50_000;
/// Grants are short-lived; extending one requires a new explicit decision.
pub const MAX_LIFETIME_SECS: i64 = 86_400;

/// The model operation charged to an evaluation grant.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Purpose {
    Turn,
    Compress,
    Eval,
}

impl Purpose {
    fn as_str(self) -> &'static str {
        match self {
            Self::Turn => "turn",
            Self::Compress => "compress",
            Self::Eval => "eval",
        }
    }
}

/// Server-owned identity for a model dispatch; never deserialize from tools.
#[derive(Clone, Copy, Debug)]
pub struct Scope {
    pub thread: Uuid,
    pub team: Uuid,
    pub machine: Uuid,
    pub user: Uuid,
    pub purpose: Purpose,
    pub eval_run: Option<Uuid>,
}

/// Explicit authority requested for a disposable evaluation machine.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NewGrant {
    pub token_limit: i64,
    pub thread_token_limit: i64,
    pub lifetime_secs: i64,
}

/// A grant contains no bearer secret. The signed-in principal remains required.
#[derive(Clone, Debug, Serialize)]
pub struct GrantView {
    pub id: Uuid,
    pub team_id: Uuid,
    pub user_id: Uuid,
    pub machine_id: Uuid,
    pub model_binding: String,
    pub token_limit: i64,
    pub thread_token_limit: i64,
    pub charged_tokens: i64,
    pub pending: bool,
    pub expires_at_unix: i64,
    pub revoked_at_unix: Option<i64>,
}

const GRANT_COLUMNS: &str = "g.id, g.team_id, g.user_id, g.machine_id, g.model_binding,
    g.token_limit, g.thread_token_limit,
    (SELECT coalesce(sum(CASE WHEN r.state='settled' THEN r.measured_tokens ELSE r.reserved_tokens END),0)::bigint
       FROM evaluation_reservations r WHERE r.grant_id=g.id),
    EXISTS(SELECT 1 FROM evaluation_reservations r WHERE r.grant_id=g.id AND r.state<>'settled'),
    extract(epoch FROM g.expires_at)::bigint, extract(epoch FROM g.revoked_at)::bigint";

fn view(row: &tokio_postgres::Row) -> GrantView {
    GrantView {
        id: row.get(0),
        team_id: row.get(1),
        user_id: row.get(2),
        machine_id: row.get(3),
        model_binding: row.get(4),
        token_limit: row.get(5),
        thread_token_limit: row.get(6),
        charged_tokens: row.get(7),
        pending: row.get(8),
        expires_at_unix: row.get(9),
        revoked_at_unix: row.get(10),
    }
}

/// Issue a grant after the service authorizes its person and machine.
///
/// The caller should use the same transaction for its authorization audit.
pub async fn issue(
    client: &impl GenericClient,
    team: Uuid,
    user: Uuid,
    machine: Uuid,
    model_binding: &str,
    new: &NewGrant,
) -> Result<GrantView> {
    if !(1..=MAX_TOKENS).contains(&new.token_limit)
        || !(1..=MAX_THREAD_TOKENS).contains(&new.thread_token_limit)
        || new.thread_token_limit > new.token_limit
        || !(1..=MAX_LIFETIME_SECS).contains(&new.lifetime_secs)
        || model_binding.is_empty()
        || model_binding.len() > 512
    {
        return Err(Error::Invalid(
            "evaluation grant needs explicit positive limits: at most 500000 total tokens, 50000 per thread, and 86400 seconds".into(),
        ));
    }
    let machine_exists = client
        .query_opt(
            "SELECT id FROM machines WHERE id=$1 AND team_id=$2 FOR UPDATE",
            &[&machine, &team],
        )
        .await?
        .is_some();
    if !machine_exists {
        return Err(Error::Denied(
            "evaluation machine is outside the team".into(),
        ));
    }
    let id = Uuid::new_v4();
    let inserted = client
        .execute(
            "INSERT INTO evaluation_grants
                (id,team_id,user_id,machine_id,model_binding,token_limit,thread_token_limit,created_at,expires_at)
             SELECT $1,$2,$3,$4,$5,$6,$7,t.at,t.at+make_interval(secs=>$8::double precision)
               FROM (SELECT clock_timestamp() AS at) t
              WHERE NOT EXISTS(SELECT 1 FROM threads WHERE machine_id=$4)
                AND NOT EXISTS(SELECT 1 FROM evaluation_grants WHERE machine_id=$4)",
            &[
                &id,
                &team,
                &user,
                &machine,
                &model_binding,
                &new.token_limit,
                &new.thread_token_limit,
                &(new.lifetime_secs as f64),
            ],
        )
        .await?;
    if inserted != 1 {
        return Err(Error::Conflict(
            "evaluation funding requires a fresh machine with no threads or prior grants".into(),
        ));
    }
    read(client, team, user, id).await
}

/// Read a person's grant without exposing another principal's authority.
pub async fn read(
    client: &impl GenericClient,
    team: Uuid,
    user: Uuid,
    id: Uuid,
) -> Result<GrantView> {
    client
        .query_opt(
            &format!("SELECT {GRANT_COLUMNS} FROM evaluation_grants g WHERE g.id=$1 AND g.team_id=$2 AND g.user_id=$3"),
            &[&id, &team, &user],
        )
        .await?
        .map(|row| view(&row))
        .ok_or_else(|| Error::Denied("evaluation grant is not available to this person".into()))
}

/// List the signed-in person's grants for the selected team.
pub async fn list(client: &impl GenericClient, team: Uuid, user: Uuid) -> Result<Vec<GrantView>> {
    Ok(client
        .query(
            &format!("SELECT {GRANT_COLUMNS} FROM evaluation_grants g WHERE g.team_id=$1 AND g.user_id=$2 ORDER BY g.created_at,g.id"),
            &[&team, &user],
        )
        .await?
        .iter()
        .map(view)
        .collect())
}

/// Revoke a person's grant without releasing unknown or already spent tokens.
pub async fn revoke(
    client: &impl GenericClient,
    team: Uuid,
    user: Uuid,
    id: Uuid,
) -> Result<GrantView> {
    read(client, team, user, id).await?;
    client
        .execute(
            "UPDATE evaluation_grants SET revoked_at=clock_timestamp()
               WHERE id=$1 AND team_id=$2 AND user_id=$3 AND revoked_at IS NULL",
            &[&id, &team, &user],
        )
        .await?;
    read(client, team, user, id).await
}

/// A committed hold. Dropping it deliberately does not release funding.
#[derive(Debug)]
pub struct Reservation {
    pub id: Uuid,
    grant: Uuid,
}

/// Durable evaluation funding shared by the isolated runtime's model routes.
#[derive(Clone)]
pub struct Funding {
    pool: Pool,
}

impl Funding {
    pub fn new(pool: Pool) -> Self {
        Self { pool }
    }

    /// Reserve the entire trusted call bound before dispatching any bytes.
    pub async fn reserve(
        &self,
        scope: Scope,
        model_binding: &str,
        bound: u64,
    ) -> Result<Reservation> {
        let bound = i64::try_from(bound)
            .ok()
            .filter(|n| (1..=MAX_THREAD_TOKENS).contains(n))
            .ok_or_else(|| {
                Error::Denied("evaluation call has no fundable full-call token bound".into())
            })?;
        if (scope.purpose == Purpose::Eval) != scope.eval_run.is_some() {
            return Err(Error::Denied(
                "evaluation funding purpose does not match its run".into(),
            ));
        }
        let mut client = self.pool.get().await?;
        let tx = client.transaction().await?;
        let thread = tx
            .query_opt(
                "SELECT team_id,machine_id,started_by,token_budget FROM threads WHERE id=$1 FOR UPDATE",
                &[&scope.thread],
            )
            .await?
            .ok_or_else(|| Error::Denied("evaluation source thread is missing".into()))?;
        if thread.get::<_, Uuid>(0) != scope.team
            || thread.get::<_, Uuid>(1) != scope.machine
            || (scope.purpose != Purpose::Eval && thread.get::<_, Uuid>(2) != scope.user)
        {
            return Err(Error::Denied(
                "evaluation source thread identity differs".into(),
            ));
        }
        let thread_limit: i64 = thread
            .get::<_, Option<i64>>(3)
            .filter(|n| *n > 0)
            .ok_or_else(|| {
                Error::Denied("evaluation thread needs an explicit positive token budget".into())
            })?;
        let grant = tx
            .query_opt(
                "SELECT id,model_binding,token_limit,thread_token_limit,expires_at>clock_timestamp()
                   FROM evaluation_grants
                  WHERE team_id=$1 AND user_id=$2 AND machine_id=$3 AND revoked_at IS NULL
                  FOR UPDATE",
                &[&scope.team, &scope.user, &scope.machine],
            )
            .await?
            .ok_or_else(|| Error::Denied("an evaluation-only grant is required".into()))?;
        let grant_id: Uuid = grant.get(0);
        if grant.get::<_, String>(1) != model_binding || !grant.get::<_, bool>(4) {
            return Err(Error::Denied(
                "evaluation grant expired or model binding differs".into(),
            ));
        }
        let (grant_charged, pending) = charges(&tx, "grant_id", grant_id).await?;
        if pending {
            return Err(Error::Denied(
                "evaluation grant has pending or unknown usage".into(),
            ));
        }
        let (thread_charged, _) = charges(&tx, "thread_id", scope.thread).await?;
        if !fits(grant_charged, bound, grant.get(2))
            || !fits(thread_charged, bound, thread_limit.min(grant.get(3)))
        {
            return Err(Error::Denied(
                "evaluation grant or thread token allowance is exhausted".into(),
            ));
        }
        if let Some(run) = scope.eval_run {
            let row = tx
                .query_opt(
                    "SELECT s.team_id,r.started_by,r.budget_tokens,r.state
                       FROM eval_runs r JOIN eval_suites s ON s.id=r.suite_id
                      WHERE r.id=$1 AND EXISTS(SELECT 1 FROM eval_cases c
                            WHERE c.id=ANY(r.case_ids) AND c.thread_id=$2)
                      FOR UPDATE OF r",
                    &[&run, &scope.thread],
                )
                .await?
                .ok_or_else(|| Error::Denied("evaluation run is missing".into()))?;
            if row.get::<_, Uuid>(0) != scope.team
                || row.get::<_, Uuid>(1) != scope.user
                || !matches!(row.get::<_, &str>(3), "queued" | "running")
            {
                return Err(Error::Denied(
                    "evaluation run authority differs or has ended".into(),
                ));
            }
            let (run_charged, _) = charges(&tx, "eval_run_id", run).await?;
            if !fits(run_charged, bound, row.get(2)) {
                return Err(Error::Denied(
                    "evaluation run token allowance is exhausted".into(),
                ));
            }
        }
        let id = Uuid::new_v4();
        let inserted = tx
            .execute(
                "INSERT INTO evaluation_reservations
                (id,grant_id,thread_id,eval_run_id,purpose,reserved_tokens)
             SELECT $1,$2,$3,$4,$5,$6
              WHERE EXISTS(SELECT 1 FROM evaluation_grants WHERE id=$2
                           AND revoked_at IS NULL AND expires_at>clock_timestamp())",
                &[
                    &id,
                    &grant_id,
                    &scope.thread,
                    &scope.eval_run,
                    &scope.purpose.as_str(),
                    &bound,
                ],
            )
            .await?;
        if inserted != 1 {
            return Err(Error::Denied(
                "evaluation grant expired before reservation".into(),
            ));
        }
        tx.commit().await?;
        Ok(Reservation {
            id,
            grant: grant_id,
        })
    }

    /// Settle one call, retaining its bound if usage cannot be trusted.
    pub async fn settle(&self, reservation: Reservation, usage: Option<&Usage>) -> Result<()> {
        let mut client = self.pool.get().await?;
        let tx = client.transaction().await?;
        tx.query_one(
            "SELECT id FROM evaluation_grants WHERE id=$1 FOR UPDATE",
            &[&reservation.grant],
        )
        .await?;
        let row = tx
            .query_one(
                "SELECT reserved_tokens,state FROM evaluation_reservations WHERE id=$1 AND grant_id=$2 FOR UPDATE",
                &[&reservation.id, &reservation.grant],
            )
            .await?;
        if row.get::<_, &str>(1) != "reserved" {
            return Err(Error::Conflict(
                "evaluation reservation was already settled".into(),
            ));
        }
        let bound: i64 = row.get(0);
        let measured = complete_usage(usage);
        let reason = match measured {
            None => Some("evaluation usage is missing or invalid; reservation retained"),
            Some(n) if n > bound => {
                Some("evaluation usage exceeds its trusted bound; reservation retained")
            }
            Some(_) => None,
        };
        let state = if reason.is_some() {
            "uncertain"
        } else {
            "settled"
        };
        tx.execute(
            "UPDATE evaluation_reservations SET state=$2,measured_tokens=$3,reason=$4,finished_at=clock_timestamp()
              WHERE id=$1",
            &[&reservation.id, &state, &measured, &reason],
        )
        .await?;
        tx.commit().await?;
        match reason {
            Some(reason) => Err(Error::Denied(reason.into())),
            None => Ok(()),
        }
    }
}

fn fits(charged: i64, bound: i64, limit: i64) -> bool {
    limit > 0 && charged.checked_add(bound).is_some_and(|sum| sum <= limit)
}

async fn charges(client: &impl GenericClient, column: &str, id: Uuid) -> Result<(i64, bool)> {
    // column is selected only by the three fixed internal callers above.
    let row = client
        .query_one(
            &format!("SELECT coalesce(sum(CASE WHEN state='settled' THEN measured_tokens ELSE reserved_tokens END),0)::bigint,
                             coalesce(bool_or(state<>'settled'),false)
                        FROM evaluation_reservations WHERE {column}=$1"),
            &[&id],
        )
        .await?;
    Ok((row.get(0), row.get(1)))
}

fn complete_usage(usage: Option<&Usage>) -> Option<i64> {
    let usage = usage?;
    let input = usage.input_tokens.filter(|n| *n >= 0)?;
    let output = usage.output_tokens.filter(|n| *n >= 0)?;
    let base = input.checked_add(output)?;
    let read = usage.cache_read_tokens.unwrap_or(0);
    let write = usage.cache_write_tokens.unwrap_or(0);
    if read < 0 || write < 0 || usage.total_tokens < base {
        return None;
    }
    let maximum = base.checked_add(read)?.checked_add(write)?;
    (usage.total_tokens <= maximum).then_some(usage.total_tokens)
}

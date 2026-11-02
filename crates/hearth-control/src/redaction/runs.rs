//! Slice 4: runs, their shards, and the workers that do them
//! (docs/plans/historical-redaction.md, migration 39).
//!
//! - **A run** applies one published profile to everything stored. An
//!   instance admin starts, pauses, resumes and cancels it; publishing a
//!   profile starts one. Each move is a guarded `UPDATE ... WHERE state =
//!   <from>` and an audit row, and pausing, resuming and cancelling bump the
//!   run's generation.
//! - **Shards.** When a run starts, its first pass is cut into shards: the
//!   thread chains whose first thread was created by the run's mark, in
//!   ranges of id, and one shard per store. When every shard is done, a
//!   catch-up pass covers the chains written to since the mark, and every
//!   store again (receipts skip what is unchanged).
//! - **Workers** ([`Runner`]) run in every control plane. Each claims a
//!   shard through a lease, does one batch (scans write each item in its own
//!   transaction, behind the run's [`Fence`]), then moves the shard's cursor.
//!   A batch cut short by a crash remains uncertain; its run is fenced and
//!   paused for reconciliation.
//! - **Threads that are running** or waiting for an approval are recorded
//!   (`redaction_deferred`) and a sweep scans each once it is idle.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use deadpool_postgres::Pool;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

use super::profiles::{self, Profile};
use super::rules::Matcher;
use super::scan::{self, Fence, Report};
use super::stores::{MEMORY, STORES};
use crate::audit::{self, Event, Outcome};
use crate::db::GenericClient;
use crate::principal::Principal;
use crate::{Error, Result};

/// `[redaction]` in the control plane's config.
#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(deny_unknown_fields, default)]
pub struct Settings {
    /// Workers in each control plane. Each uses one database connection of
    /// the serving pool at a time, and the sweep one more. 0: none.
    pub workers: u32,
    /// Thread chains in a shard of the first pass.
    pub shard_threads: u32,
    /// Items in a batch: thread chains, or a store's items.
    pub batch: u32,
    /// How long a batch may run before its outcome is treated as uncertain.
    pub lease_secs: u64,
    /// How often an idle worker looks for work.
    pub poll_secs: u64,
    /// How often deferred threads are tried again.
    pub sweep_secs: u64,
    /// Retained for existing configuration; uncertain batches are not retried.
    pub max_failures: u32,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            workers: 1,
            shard_threads: 500,
            batch: 50,
            lease_secs: 120,
            poll_secs: 5,
            sweep_secs: 60,
            max_failures: 3,
        }
    }
}

impl Settings {
    pub fn validate(&self) -> Result<()> {
        let within = |name: &str, value: u64, lo: u64, hi: u64| {
            if value < lo || value > hi {
                Err(Error::Invalid(format!(
                    "redaction.{name} must be between {lo} and {hi}"
                )))
            } else {
                Ok(())
            }
        };
        // The serving pool has 16 connections; leave most of them to serving.
        within("workers", self.workers.into(), 0, 8)?;
        within("shard_threads", self.shard_threads.into(), 1, 100_000)?;
        within("batch", self.batch.into(), 1, 1_000)?;
        within("lease_secs", self.lease_secs, 10, 3_600)?;
        within("poll_secs", self.poll_secs, 1, 3_600)?;
        within("sweep_secs", self.sweep_secs, 1, 86_400)?;
        within("max_failures", self.max_failures.into(), 1, 100)
    }
}

/// A run as listed.
#[derive(Clone, Debug, Serialize)]
pub struct Run {
    pub id: Uuid,
    pub profile_id: Uuid,
    pub profile_name: String,
    pub state: String,
    pub pass: i16,
    pub generation: i32,
    /// What the run did so far: its shards' counts and its sweeps'.
    pub counts: Report,
    pub error: Option<String>,
    pub requested_by: Option<Uuid>,
    pub created_at_unix: i64,
    pub started_at_unix: Option<i64>,
    pub finished_at_unix: Option<i64>,
    /// Where the WAL stood when the run finished.
    pub finished_lsn: Option<String>,
    pub shards: Progress,
    /// Threads still left for later.
    pub deferred: i64,
}

/// A run's shards by state, over both passes.
#[derive(Clone, Debug, Default, Serialize)]
pub struct Progress {
    pub total: i64,
    pub queued: i64,
    pub running: i64,
    pub completed: i64,
    pub failed: i64,
    pub cancelled: i64,
    pub uncertain: i64,
}

/// One shard, as a run's page shows it.
#[derive(Clone, Debug, Serialize)]
pub struct Shard {
    pub pass: i16,
    pub idx: i32,
    pub kind: String,
    pub table_name: Option<String>,
    pub state: String,
    pub failures: i32,
    pub error: Option<String>,
    pub counts: Report,
}

/// A thread a run left for later.
#[derive(Clone, Debug, Serialize)]
pub struct Deferred {
    pub thread_id: Uuid,
    pub deferred_at_unix: i64,
    pub swept_at_unix: Option<i64>,
    pub state: String,
}

/// A run with its shards and deferred threads.
#[derive(Clone, Debug, Serialize)]
pub struct Detail {
    #[serde(flatten)]
    pub run: Run,
    pub shard_list: Vec<Shard>,
    pub deferred_threads: Vec<Deferred>,
}

const RUN_COLUMNS: &str =
    "r.id, r.profile_id, p.name, r.state, r.pass, r.generation, r.counts, r.error,
     r.requested_by, extract(epoch FROM r.created_at)::bigint,
     extract(epoch FROM r.started_at)::bigint, extract(epoch FROM r.finished_at)::bigint,
     r.finished_lsn::text,
     (SELECT count(*) FROM redaction_shards s WHERE s.run_id = r.id),
     (SELECT count(*) FROM redaction_shards s WHERE s.run_id = r.id AND s.state = 'queued'),
     (SELECT count(*) FROM redaction_shards s WHERE s.run_id = r.id AND s.state = 'running'),
     (SELECT count(*) FROM redaction_shards s WHERE s.run_id = r.id AND s.state = 'completed'),
     (SELECT count(*) FROM redaction_shards s WHERE s.run_id = r.id AND s.state = 'failed'),
     (SELECT count(*) FROM redaction_shards s WHERE s.run_id = r.id AND s.state = 'cancelled'),
     (SELECT count(*) FROM redaction_deferred d WHERE d.run_id = r.id AND d.swept_at IS NULL),
     (SELECT coalesce(jsonb_agg(s.counts), '[]') FROM redaction_shards s WHERE s.run_id = r.id),
     (SELECT coalesce(jsonb_agg(d.counts), '[]') FROM redaction_deferred d WHERE d.run_id = r.id),
     (SELECT count(*) FROM redaction_shards s WHERE s.run_id = r.id AND s.state = 'uncertain')";

fn report(value: Value) -> Result<Report> {
    serde_json::from_value(value).map_err(|e| Error::Internal(format!("stored counts: {e}")))
}

fn run(row: &tokio_postgres::Row) -> Result<Run> {
    // Shards' and sweeps' counts, summed.
    let mut counts = Report::default();
    for part in [row.get::<_, Value>(20), row.get::<_, Value>(21)] {
        for item in part.as_array().cloned().unwrap_or_default() {
            counts.add(&report(item)?);
        }
    }
    Ok(Run {
        id: row.get(0),
        profile_id: row.get(1),
        profile_name: row.get(2),
        state: row.get(3),
        pass: row.get(4),
        generation: row.get(5),
        counts,
        error: row.get(7),
        requested_by: row.get(8),
        created_at_unix: row.get(9),
        started_at_unix: row.get(10),
        finished_at_unix: row.get(11),
        finished_lsn: row.get(12),
        shards: Progress {
            total: row.get(13),
            queued: row.get(14),
            running: row.get(15),
            completed: row.get(16),
            failed: row.get(17),
            cancelled: row.get(18),
            uncertain: row.get(22),
        },
        deferred: row.get(19),
    })
}

/// Every run, newest first.
pub async fn list(client: &impl GenericClient, who: &Principal) -> Result<Vec<Run>> {
    profiles::may_manage(who)?;
    client
        .query(
            &format!(
                "SELECT {RUN_COLUMNS} FROM redaction_runs r
                   JOIN redaction_profiles p ON p.id = r.profile_id
                  ORDER BY r.created_at DESC, r.id"
            ),
            &[],
        )
        .await?
        .iter()
        .map(run)
        .collect()
}

async fn one(client: &impl GenericClient, id: Uuid) -> Result<Run> {
    let row = client
        .query_opt(
            &format!(
                "SELECT {RUN_COLUMNS} FROM redaction_runs r
                   JOIN redaction_profiles p ON p.id = r.profile_id WHERE r.id = $1"
            ),
            &[&id],
        )
        .await?
        .ok_or_else(|| Error::NotFound(format!("no redaction run {id}")))?;
    run(&row)
}

/// A run with its shards and deferred threads.
pub async fn detail(client: &impl GenericClient, who: &Principal, id: Uuid) -> Result<Detail> {
    profiles::may_manage(who)?;
    let run = one(client, id).await?;
    let shard_list = client
        .query(
            "SELECT pass, idx, kind, table_name, state, failures, error, counts
               FROM redaction_shards WHERE run_id = $1 ORDER BY pass, idx",
            &[&id],
        )
        .await?
        .iter()
        .map(|row| {
            Ok(Shard {
                pass: row.get(0),
                idx: row.get(1),
                kind: row.get(2),
                table_name: row.get(3),
                state: row.get(4),
                failures: row.get(5),
                error: row.get(6),
                counts: report(row.get(7))?,
            })
        })
        .collect::<Result<_>>()?;
    let deferred_threads = client
        .query(
            "SELECT thread_id, extract(epoch FROM deferred_at)::bigint,
                    extract(epoch FROM swept_at)::bigint, sweep_state
               FROM redaction_deferred WHERE run_id = $1 ORDER BY deferred_at, thread_id",
            &[&id],
        )
        .await?
        .iter()
        .map(|row| Deferred {
            thread_id: row.get(0),
            deferred_at_unix: row.get(1),
            swept_at_unix: row.get(2),
            state: row.get(3),
        })
        .collect();
    Ok(Detail {
        run,
        shard_list,
        deferred_threads,
    })
}

async fn audit(
    client: &impl GenericClient,
    who: &Principal,
    action: &'static str,
    detail: Value,
) -> Result<()> {
    audit::record(
        client,
        Event {
            actor: who,
            action,
            outcome: Outcome::Ok,
            team: None,
            machine: None,
            host: None,
            detail,
        },
    )
    .await
}

/// Queue a run of `profile`, unless it has a run that has not finished.
/// Returns the new run's id. Publishing a profile calls this.
pub(crate) async fn enqueue(
    client: &deadpool_postgres::Transaction<'_>,
    who: &Principal,
    profile: Uuid,
) -> Result<Option<Uuid>> {
    let id: Option<Uuid> = client
        .query_opt(
            "INSERT INTO redaction_runs (profile_id, requested_by)
             SELECT id, $2 FROM redaction_profiles WHERE id = $1 AND status = 'published'
             ON CONFLICT (profile_id) WHERE state IN ('queued', 'running', 'paused', 'cancelling')
                 DO NOTHING
             RETURNING id",
            &[&profile, &who.user_id()],
        )
        .await?
        .map(|row| row.get(0));
    if let Some(id) = id {
        audit(
            client,
            who,
            "redaction.run.requested",
            json!({"run": id, "profile": profile}),
        )
        .await?;
    }
    Ok(id)
}

/// Start a run of a published profile (an instance admin or the local
/// admin). Refused while the profile has a run that has not finished.
pub async fn start(
    client: &mut deadpool_postgres::ClientWrapper,
    who: &Principal,
    profile: Uuid,
) -> Result<Run> {
    profiles::may_manage(who)?;
    let tx = client.transaction().await?;
    let status: Option<String> = tx
        .query_opt(
            "SELECT status FROM redaction_profiles WHERE id = $1",
            &[&profile],
        )
        .await?
        .map(|row| row.get(0));
    match status.as_deref() {
        None => return Err(Error::NotFound(format!("no redaction profile {profile}"))),
        Some("published") => {}
        Some(other) => {
            return Err(Error::Conflict(format!(
                "profile {profile} is {other}; only a published profile runs"
            )));
        }
    }
    let id = enqueue(&tx, who, profile).await?.ok_or_else(|| {
        Error::Conflict(format!("profile {profile} has a run that has not finished"))
    })?;
    let run = one(&tx, id).await?;
    tx.commit().await?;
    Ok(run)
}

/// Move a run from one of `from` to `to`, bumping its generation, and
/// record who did it.
async fn change(
    client: &mut deadpool_postgres::ClientWrapper,
    who: &Principal,
    id: Uuid,
    from: &[&str],
    to: &str,
    action: &'static str,
) -> Result<Run> {
    profiles::may_manage(who)?;
    let tx = client.transaction().await?;
    let moved = tx
        .execute(
            "UPDATE redaction_runs SET state = $3, generation = generation + 1
              WHERE id = $1 AND state = ANY($2)
                AND ($3 <> 'running' OR NOT EXISTS (
                    SELECT 1 FROM redaction_shards WHERE run_id = $1 AND state = 'uncertain'))",
            &[&id, &from, &to],
        )
        .await?;
    if moved == 0 {
        let run = one(&tx, id).await?;
        return Err(Error::Conflict(format!(
            "redaction run {id} is {}; it cannot be {}",
            run.state,
            action.trim_start_matches("redaction.run.")
        )));
    }
    audit(&tx, who, action, json!({"run": id, "state": to})).await?;
    let run = one(&tx, id).await?;
    tx.commit().await?;
    Ok(run)
}

/// Pause a running run: workers stop at their next write.
pub async fn pause(
    client: &mut deadpool_postgres::ClientWrapper,
    who: &Principal,
    id: Uuid,
) -> Result<Run> {
    change(
        client,
        who,
        id,
        &["running"],
        "paused",
        "redaction.run.paused",
    )
    .await
}

/// Resume a paused run.
pub async fn resume(
    client: &mut deadpool_postgres::ClientWrapper,
    who: &Principal,
    id: Uuid,
) -> Result<Run> {
    change(
        client,
        who,
        id,
        &["paused"],
        "running",
        "redaction.run.resumed",
    )
    .await
}

/// Cancel a run that has not finished: workers stop at their next write,
/// and a worker settles it.
pub async fn cancel(
    client: &mut deadpool_postgres::ClientWrapper,
    who: &Principal,
    id: Uuid,
) -> Result<Run> {
    change(
        client,
        who,
        id,
        &["queued", "running", "paused"],
        "cancelling",
        "redaction.run.cancelled",
    )
    .await
}

/// A shard a worker holds.
#[derive(Clone, Debug)]
pub struct Claim {
    pub run: Uuid,
    pub pass: i16,
    pub idx: i32,
    pub profile: Uuid,
    pub generation: i32,
    table: Option<String>,
    lo: Option<Uuid>,
    hi: Option<Uuid>,
    cursor: Option<Value>,
}

/// What one tick of a worker did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Tick {
    /// Nothing to do.
    Idle,
    /// A queued run started (or failed to: its profile was retired).
    Started(Uuid),
    /// A run moved on: its first pass was done, or it finished.
    Settled(Uuid),
    /// One batch of a shard.
    Worked(Worked),
}

/// What one batch did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Worked {
    /// The shard moved on, or finished.
    Done { run: Uuid, finished: bool },
    /// The fence stopped the batch; it is unstarted or uncertain.
    Fenced(Uuid),
    /// The claim was lost before the cursor could move.
    Lost(Uuid),
    /// The batch failed and its outcome is uncertain.
    Failed(Uuid),
}

/// Where a worker stops, as if its process died there (tests only).
#[doc(hidden)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Crash {
    /// After a batch's writes, before its cursor moved.
    AfterBatch,
}

/// The workers of one control plane.
pub struct Runner {
    pool: Pool,
    owner: String,
    settings: Settings,
    profiles: Mutex<HashMap<Uuid, Arc<(Profile, Matcher)>>>,
    crash: Option<Crash>,
}

impl Runner {
    /// Workers holding leases as `owner` (this control plane's instance id).
    pub fn new(pool: Pool, owner: String, settings: Settings) -> Runner {
        Runner {
            pool,
            owner,
            settings,
            profiles: Mutex::new(HashMap::new()),
            crash: None,
        }
    }

    #[doc(hidden)]
    pub fn crash_at(mut self, crash: Crash) -> Runner {
        self.crash = Some(crash);
        self
    }

    pub fn settings(&self) -> &Settings {
        &self.settings
    }

    async fn profile(&self, id: Uuid) -> Result<Arc<(Profile, Matcher)>> {
        if let Some(found) = self.profiles.lock().expect("profiles").get(&id) {
            return Ok(found.clone());
        }
        let client = self.pool.get().await?;
        let loaded = Arc::new(profiles::load(&*client, id).await?);
        self.profiles
            .lock()
            .expect("profiles")
            .insert(id, loaded.clone());
        Ok(loaded)
    }

    /// One step: start a queued run, or settle one, or do a batch of a
    /// shard.
    pub async fn tick(&self) -> Result<Tick> {
        if let Some(id) = self.start_queued().await? {
            return Ok(Tick::Started(id));
        }
        if let Some(id) = self.settle().await? {
            return Ok(Tick::Settled(id));
        }
        if let Some(claim) = self.claim().await? {
            return Ok(Tick::Worked(self.work(&claim).await?));
        }
        Ok(Tick::Idle)
    }

    /// Start the oldest queued run: its first pass's shards, from a mark of
    /// now. A run whose profile was retired meanwhile fails instead.
    pub async fn start_queued(&self) -> Result<Option<Uuid>> {
        let mut client = self.pool.get().await?;
        let tx = client.transaction().await?;
        let Some(row) = tx
            .query_opt(
                "SELECT r.id, p.status FROM redaction_runs r
                   JOIN redaction_profiles p ON p.id = r.profile_id
                  WHERE r.state = 'queued' ORDER BY r.created_at, r.id
                  LIMIT 1 FOR UPDATE OF r SKIP LOCKED",
                &[],
            )
            .await?
        else {
            return Ok(None);
        };
        let (id, status): (Uuid, String) = (row.get(0), row.get(1));
        if status != "published" {
            fail(&tx, id, "its profile is no longer published").await?;
            tx.commit().await?;
            return Ok(Some(id));
        }
        tx.execute(
            "UPDATE redaction_runs SET state = 'running', started_at = clock_timestamp(),
                    mark = clock_timestamp()
              WHERE id = $1",
            &[&id],
        )
        .await?;
        self.shards(&tx, id, 1).await?;
        audit(
            &tx,
            &Principal::System,
            "redaction.run.started",
            json!({"run": id}),
        )
        .await?;
        tx.commit().await?;
        Ok(Some(id))
    }

    /// Cut a pass into shards. The first pass: the chains whose first thread
    /// was created by the run's mark, `shard_threads` to a shard, by id. The
    /// catch-up: one shard of the chains written to since the mark. Each
    /// pass: one shard per store but memory.
    async fn shards(&self, tx: &impl GenericClient, run: Uuid, pass: i16) -> Result<()> {
        let bounds: Vec<Uuid> = if pass == 1 {
            tx.query(
                "SELECT id FROM (
                     SELECT t.id, row_number() OVER (ORDER BY t.id) AS n
                       FROM threads t, redaction_runs r
                      WHERE r.id = $1 AND t.predecessor_thread_id IS NULL
                        AND t.created_at <= r.mark
                 ) x WHERE n > 1 AND (n - 1) % $2 = 0 ORDER BY id",
                &[&run, &i64::from(self.settings.shard_threads)],
            )
            .await?
            .iter()
            .map(|row| row.get(0))
            .collect()
        } else {
            Vec::new()
        };
        let mut idx = 0_i32;
        let mut lo: Option<Uuid> = None;
        for hi in bounds.iter().copied().map(Some).chain([None]) {
            tx.execute(
                "INSERT INTO redaction_shards (run_id, pass, idx, kind, lo, hi)
                 VALUES ($1, $2, $3, 'threads', $4, $5)",
                &[&run, &pass, &idx, &lo, &hi],
            )
            .await?;
            idx += 1;
            lo = hi;
        }
        for store in STORES.iter().filter(|s| !MEMORY.contains(&s.table)) {
            tx.execute(
                "INSERT INTO redaction_shards (run_id, pass, idx, kind, table_name)
                 VALUES ($1, $2, $3, 'store', $4)",
                &[&run, &pass, &idx, &store.table],
            )
            .await?;
            idx += 1;
        }
        Ok(())
    }

    /// Move one run on: a cancelling run is cancelled; a running run whose
    /// profile was retired fails; a running run whose pass has no open
    /// shard goes on to its catch-up, or finishes.
    pub async fn settle(&self) -> Result<Option<Uuid>> {
        let mut client = self.pool.get().await?;
        let tx = client.transaction().await?;
        let Some(row) = tx
            .query_opt(
                "SELECT r.id, r.state, r.pass, p.status FROM redaction_runs r
                   JOIN redaction_profiles p ON p.id = r.profile_id
                  WHERE r.state = 'cancelling'
                     OR (r.state = 'running' AND (p.status <> 'published' OR NOT EXISTS (
                             SELECT 1 FROM redaction_shards s
                              WHERE s.run_id = r.id AND s.pass = r.pass
                                AND s.state IN ('queued', 'running', 'uncertain'))))
                  ORDER BY r.created_at, r.id
                  LIMIT 1 FOR UPDATE OF r SKIP LOCKED",
                &[],
            )
            .await?
        else {
            return Ok(None);
        };
        let (id, state, pass, status): (Uuid, String, i16, String) =
            (row.get(0), row.get(1), row.get(2), row.get(3));
        if state == "cancelling" {
            tx.execute(
                "UPDATE redaction_shards SET state = 'cancelled', lease_owner = NULL,
                        lease_expires_at = NULL
                  WHERE run_id = $1 AND state IN ('queued', 'running')",
                &[&id],
            )
            .await?;
            finish(&tx, id, "cancelled", None).await?;
        } else if status != "published" {
            tx.execute(
                "UPDATE redaction_shards SET state = 'cancelled', lease_owner = NULL,
                        lease_expires_at = NULL
                  WHERE run_id = $1 AND state IN ('queued', 'running')",
                &[&id],
            )
            .await?;
            fail(&tx, id, "its profile was retired").await?;
        } else {
            let failed: i64 = tx
                .query_one(
                    "SELECT count(*) FROM redaction_shards
                      WHERE run_id = $1 AND pass = $2 AND state = 'failed'",
                    &[&id, &pass],
                )
                .await?
                .get(0);
            if failed > 0 {
                fail(&tx, id, &format!("{failed} of its shards failed")).await?;
            } else if pass == 1 {
                tx.execute(
                    "UPDATE redaction_runs SET pass = 2, catch_up_mark = clock_timestamp()
                      WHERE id = $1",
                    &[&id],
                )
                .await?;
                self.shards(&tx, id, 2).await?;
            } else {
                finish(&tx, id, "completed", None).await?;
            }
        }
        tx.commit().await?;
        Ok(Some(id))
    }

    /// Claim only work that has never begun. Interrupted claims are fenced
    /// and made uncertain before another batch is selected.
    pub async fn claim(&self) -> Result<Option<Claim>> {
        self.quarantine_expired().await?;
        let client = self.pool.get().await?;
        let row = client
            .query_opt(
                "WITH pick AS (
                     SELECT s.run_id, s.pass, s.idx, r.generation FROM redaction_shards s
                       JOIN redaction_runs r ON r.id = s.run_id
                       JOIN redaction_profiles p ON p.id = r.profile_id
                      WHERE r.state = 'running' AND p.status = 'published' AND s.pass = r.pass
                        AND s.state = 'queued'
                      ORDER BY r.created_at, s.pass, s.idx
                      LIMIT 1 FOR UPDATE OF s SKIP LOCKED
                 )
                 UPDATE redaction_shards s
                    SET state = 'running', lease_owner = $1,
                        lease_expires_at = clock_timestamp() + make_interval(secs => $2),
                        claimed_generation = pick.generation
                   FROM pick
                  WHERE (s.run_id, s.pass, s.idx) = (pick.run_id, pick.pass, pick.idx)
                 RETURNING s.run_id, s.pass, s.idx, s.kind, s.table_name, s.lo, s.hi, s.cursor,
                           s.claimed_generation,
                           (SELECT r.profile_id FROM redaction_runs r WHERE r.id = s.run_id)",
                &[&self.owner, &(self.settings.lease_secs as f64)],
            )
            .await?;
        Ok(row.map(|row| Claim {
            run: row.get(0),
            pass: row.get(1),
            idx: row.get(2),
            table: row.get(4),
            lo: row.get(5),
            hi: row.get(6),
            cursor: row.get(7),
            generation: row.get(8),
            profile: row.get(9),
        }))
    }

    /// The next chains of a threads shard after its cursor: their first
    /// threads' ids.
    async fn next_chains(&self, client: &impl GenericClient, claim: &Claim) -> Result<Vec<Uuid>> {
        let after: Option<Uuid> = claim
            .cursor
            .as_ref()
            .and_then(Value::as_str)
            .and_then(|s| s.parse().ok());
        let limit = i64::from(self.settings.batch);
        let rows = if claim.pass == 1 {
            client
                .query(
                    "SELECT t.id FROM threads t, redaction_runs r
                      WHERE r.id = $1 AND t.predecessor_thread_id IS NULL
                        AND t.created_at <= r.mark
                        AND ($2::uuid IS NULL OR t.id >= $2) AND ($3::uuid IS NULL OR t.id < $3)
                        AND ($4::uuid IS NULL OR t.id > $4)
                      ORDER BY t.id LIMIT $5",
                    &[&claim.run, &claim.lo, &claim.hi, &after, &limit],
                )
                .await?
        } else {
            // The chains written to since the mark: each touched thread's
            // first thread.
            client
                .query(
                    "WITH RECURSIVE touched AS (
                         SELECT DISTINCT e.thread_id AS id FROM thread_events e, redaction_runs r
                          WHERE r.id = $1 AND e.at > r.mark
                         UNION
                         SELECT t.id FROM threads t, redaction_runs r
                          WHERE r.id = $1 AND t.created_at > r.mark
                     ), up AS (
                         SELECT t.id, t.predecessor_thread_id, 0 AS depth
                           FROM threads t JOIN touched USING (id)
                         UNION ALL
                         SELECT p.id, p.predecessor_thread_id, up.depth + 1
                           FROM threads p JOIN up ON p.id = up.predecessor_thread_id
                          WHERE up.depth < 64
                     )
                     SELECT DISTINCT id FROM up
                      WHERE predecessor_thread_id IS NULL AND ($2::uuid IS NULL OR id > $2)
                      ORDER BY id LIMIT $3",
                    &[&claim.run, &after, &limit],
                )
                .await?
        };
        Ok(rows.iter().map(|row| row.get(0)).collect())
    }

    /// One batch of a claimed shard, then its cursor. A fenced batch hands
    /// the shard back and moves nothing.
    pub async fn work(&self, claim: &Claim) -> Result<Worked> {
        match self.batch(claim).await {
            Ok((report, next, finished)) => {
                if self.crash == Some(Crash::AfterBatch) {
                    return Err(Error::Internal("crashed after a batch (tests)".into()));
                }
                if report.fenced {
                    if report.wrote() {
                        self.hand_back(claim, None).await?;
                    } else {
                        // The fence refused this batch before it wrote. Its
                        // current cursor still identifies unstarted work.
                        let client = self.pool.get().await?;
                        client.execute(
                            "UPDATE redaction_shards SET state = 'queued', lease_owner = NULL, lease_expires_at = NULL WHERE run_id = $1 AND pass = $2 AND idx = $3 AND state = 'running' AND lease_owner = $4 AND claimed_generation = $5",
                            &[&claim.run, &claim.pass, &claim.idx, &self.owner, &claim.generation],
                        ).await?;
                    }
                    return Ok(Worked::Fenced(claim.run));
                }
                self.advance(claim, report, next, finished).await
            }
            Err(e) => {
                let why = e.to_string();
                self.hand_back(claim, Some(&why)).await?;
                Ok(Worked::Failed(claim.run))
            }
        }
    }

    /// Scan one batch. Returns what it did, the cursor after it, and whether
    /// the shard is done.
    async fn batch(&self, claim: &Claim) -> Result<(Report, Option<Value>, bool)> {
        let loaded = self.profile(claim.profile).await?;
        let (profile, matcher) = (&loaded.0, &loaded.1);
        let fence = Fence {
            run: claim.run,
            generation: claim.generation,
            states: &["running"],
        };
        let mut client = self.pool.get().await?;
        let limit = u64::from(self.settings.batch);
        let mut report = Report::default();
        // Retired when it was loaded: the fence would refuse every write.
        if profile.status != "published" {
            report.fenced = true;
            return Ok((report, None, false));
        }
        match claim.table.as_deref() {
            None => {
                let chains = self.next_chains(&*client, claim).await?;
                let mut last = None;
                for chain in &chains {
                    let done = scan::scan_thread(
                        &mut client,
                        profile,
                        matcher,
                        claim.run,
                        Some(&fence),
                        *chain,
                    )
                    .await?;
                    report.add(&done);
                    if report.fenced {
                        break;
                    }
                    last = Some(json!(chain));
                }
                Ok((report, last, (chains.len() as u64) < limit))
            }
            Some(table) => {
                let (done, next) = scan::scan_store(
                    &*client,
                    profile,
                    matcher,
                    claim.run,
                    Some(&fence),
                    table,
                    claim.cursor.as_ref(),
                    limit as i64,
                )
                .await?;
                let read = done.tables.get(table).map_or(0, |t| t.scanned + t.skipped);
                Ok((done, next, read < limit))
            }
        }
    }

    /// Record a batch: its deferred threads, its counts, the cursor after
    /// it, and whether the shard is done; only while this worker still holds
    /// the shard at its generation. A shard with more to do goes back to the
    /// queue, so any worker takes its next batch.
    async fn advance(
        &self,
        claim: &Claim,
        mut report: Report,
        next: Option<Value>,
        finished: bool,
    ) -> Result<Worked> {
        let mut client = self.pool.get().await?;
        let tx = client.transaction().await?;
        let Some(row) = tx
            .query_opt(
                "SELECT counts FROM redaction_shards
                  WHERE run_id = $1 AND pass = $2 AND idx = $3 AND state = 'running'
                    AND lease_owner = $4 AND claimed_generation = $5
                  FOR UPDATE",
                &[
                    &claim.run,
                    &claim.pass,
                    &claim.idx,
                    &self.owner,
                    &claim.generation,
                ],
            )
            .await?
        else {
            return Ok(Worked::Lost(claim.run));
        };
        for thread in &report.busy {
            tx.execute(
                "INSERT INTO redaction_deferred (run_id, thread_id) VALUES ($1, $2)
                 ON CONFLICT DO NOTHING",
                &[&claim.run, thread],
            )
            .await?;
        }
        // The deferred threads are rows of their own.
        report.busy.clear();
        let mut counts = report_or_default(row.get(0))?;
        counts.add(&report);
        let counts =
            serde_json::to_value(&counts).map_err(|e| Error::Internal(format!("counts: {e}")))?;
        tx.execute(
            "UPDATE redaction_shards
                SET cursor = coalesce($6, cursor), counts = $7,
                    state = CASE WHEN $8 THEN 'completed' ELSE 'queued' END,
                    lease_owner = NULL, lease_expires_at = NULL
              WHERE run_id = $1 AND pass = $2 AND idx = $3 AND lease_owner = $4
                AND claimed_generation = $5",
            &[
                &claim.run,
                &claim.pass,
                &claim.idx,
                &self.owner,
                &claim.generation,
                &next,
                &counts,
                &finished,
            ],
        )
        .await?;
        tx.commit().await?;
        Ok(Worked::Done {
            run: claim.run,
            finished,
        })
    }

    /// Fence the run and retain all in-flight shards as uncertain. The run
    /// lock waits for writes already inside their fence to finish.
    async fn quarantine(&self, run: Uuid, reason: &str) -> Result<u64> {
        let mut client = self.pool.get().await?;
        let tx = client.transaction().await?;
        let Some(row) = tx
            .query_opt(
                "SELECT state FROM redaction_runs WHERE id = $1 FOR UPDATE",
                &[&run],
            )
            .await?
        else {
            return Ok(0);
        };
        let state: String = row.get(0);
        if !matches!(
            state.as_str(),
            "running" | "paused" | "completed" | "cancelled" | "failed"
        ) {
            return Ok(0);
        }
        tx.execute(
            "UPDATE redaction_runs SET state = CASE WHEN state = 'running' THEN 'paused' ELSE state END, generation = generation + 1 WHERE id = $1",
            &[&run],
        )
        .await?;
        let count = tx.execute(
            "UPDATE redaction_shards SET state = 'uncertain', error = $2, lease_owner = NULL, lease_expires_at = NULL WHERE run_id = $1 AND state = 'running'",
            &[&run, &reason],
        ).await?;
        let deferred = tx.execute(
            "UPDATE redaction_deferred SET sweep_state = 'uncertain', sweep_owner = NULL WHERE run_id = $1 AND sweep_state = 'running'",
            &[&run],
        ).await?;
        tx.commit().await?;
        Ok(count + deferred)
    }

    async fn quarantine_expired(&self) -> Result<()> {
        let client = self.pool.get().await?;
        let rows = client.query(
            "SELECT s.run_id FROM redaction_shards s JOIN redaction_runs r ON r.id = s.run_id WHERE s.state = 'running' AND r.state IN ('running', 'paused') AND (s.lease_expires_at < clock_timestamp() OR s.claimed_generation < r.generation)
             UNION SELECT d.run_id FROM redaction_deferred d JOIN redaction_runs r ON r.id = d.run_id WHERE d.sweep_state = 'running' AND r.state IN ('running', 'paused', 'completed', 'cancelled', 'failed') AND d.sweep_started_at < clock_timestamp() - make_interval(secs => $1)",
            &[&(self.settings.lease_secs as f64)],
        ).await?;
        drop(client);
        for row in rows {
            self.quarantine(
                row.get(0),
                "redaction batch outcome is uncertain; reconciliation required",
            )
            .await?;
        }
        Ok(())
    }

    async fn hand_back(&self, claim: &Claim, failure: Option<&str>) -> Result<()> {
        let reason = failure.unwrap_or("redaction batch was interrupted; reconciliation required");
        let reason: String = reason.chars().take(1900).collect();
        self.quarantine(claim.run, &format!("batch outcome is uncertain: {reason}"))
            .await?;
        Ok(())
    }

    /// Claim each deferred sweep before it can write. An interrupted claim
    /// is never picked up again; expiry fences it as uncertain.
    pub async fn sweep(&self) -> Result<Report> {
        self.quarantine_expired().await?;
        let rows = {
            let client = self.pool.get().await?;
            client
                .query(
                    "SELECT d.run_id, d.thread_id, r.profile_id, r.generation
                   FROM redaction_deferred d JOIN redaction_runs r ON r.id = d.run_id
                  WHERE d.sweep_state = 'pending' AND r.state IN ('running', 'completed')
                    AND NOT EXISTS (SELECT 1 FROM threads t WHERE t.id = d.thread_id AND t.state IN ('running', 'waiting_approval', 'waiting_budget'))
                  ORDER BY d.deferred_at, d.thread_id LIMIT $1",
                    &[&i64::from(self.settings.batch)],
                )
                .await?
        };
        let mut swept = Report::default();
        for row in rows {
            let (run, thread, profile, generation): (Uuid, Uuid, Uuid, i32) =
                (row.get(0), row.get(1), row.get(2), row.get(3));
            let mut client = self.pool.get().await?;
            let claimed = client.execute(
                "UPDATE redaction_deferred SET sweep_state = 'running', sweep_owner = $3, sweep_started_at = clock_timestamp() WHERE run_id = $1 AND thread_id = $2 AND sweep_state = 'pending'",
                &[&run, &thread, &self.owner],
            ).await?;
            if claimed == 0 {
                continue;
            }
            let loaded = match self.profile(profile).await {
                Ok(loaded) => loaded,
                Err(error) => {
                    self.quarantine(
                        run,
                        "deferred sweep outcome is uncertain; reconciliation required",
                    )
                    .await?;
                    return Err(error);
                }
            };
            let fence = Fence {
                run,
                generation,
                states: &["running", "completed"],
            };
            let mut done = match scan::scan_thread(
                &mut client,
                &loaded.0,
                &loaded.1,
                run,
                Some(&fence),
                thread,
            )
            .await
            {
                Ok(done) => done,
                Err(error) => {
                    self.quarantine(
                        run,
                        "deferred sweep outcome is uncertain; reconciliation required",
                    )
                    .await?;
                    return Err(error);
                }
            };
            if self.crash == Some(Crash::AfterBatch) {
                return Err(Error::Internal(
                    "crashed after a sweep batch (tests)".into(),
                ));
            }
            if done.fenced || !done.busy.is_empty() {
                if done.wrote() {
                    self.quarantine(
                        run,
                        "deferred sweep was interrupted; reconciliation required",
                    )
                    .await?;
                } else {
                    client.execute(
                        "UPDATE redaction_deferred SET sweep_state = 'pending', sweep_owner = NULL, sweep_started_at = NULL WHERE run_id = $1 AND thread_id = $2 AND sweep_state = 'running' AND sweep_owner = $3",
                        &[&run, &thread, &self.owner],
                    ).await?;
                }
                continue;
            }
            done.busy.clear();
            let counts =
                serde_json::to_value(&done).map_err(|e| Error::Internal(format!("counts: {e}")))?;
            client.execute(
                "WITH held AS (SELECT id FROM redaction_runs WHERE id = $1 AND generation = $4 AND state IN ('running', 'completed') FOR UPDATE) UPDATE redaction_deferred SET swept_at = clock_timestamp(), counts = $3, sweep_state = 'completed', sweep_owner = NULL FROM held WHERE run_id = $1 AND thread_id = $2 AND sweep_state = 'running' AND sweep_owner = $5",
                &[&run, &thread, &counts, &generation, &self.owner],
            ).await?;
            swept.add(&done);
        }
        Ok(swept)
    }

    /// Mark this control plane's interrupted shards uncertain at shutdown.
    pub async fn release(&self) -> Result<u64> {
        let client = self.pool.get().await?;
        let rows = client.query("SELECT run_id FROM redaction_shards WHERE state = 'running' AND lease_owner = $1 UNION SELECT run_id FROM redaction_deferred WHERE sweep_state = 'running' AND sweep_owner = $1", &[&self.owner]).await?;
        drop(client);
        let mut changed = 0;
        for row in rows {
            changed += self
                .quarantine(
                    row.get(0),
                    "worker stopped; batch outcome uncertain; reconciliation required",
                )
                .await?;
        }
        Ok(changed)
    }

    /// Tick until there is nothing to do, then sweep (tests). Bounded.
    #[doc(hidden)]
    pub async fn drain_for_tests(&self) -> Result<Vec<Tick>> {
        let mut ticks = Vec::new();
        for _ in 0..10_000 {
            match self.tick().await? {
                Tick::Idle => return Ok(ticks),
                tick => ticks.push(tick),
            }
        }
        Err(Error::Internal("the runner never went idle".into()))
    }
}

fn report_or_default(value: Value) -> Result<Report> {
    if value == json!({}) {
        return Ok(Report::default());
    }
    report(value)
}

/// End a run: its state, when, and where the WAL stood.
async fn finish(
    tx: &impl GenericClient,
    id: Uuid,
    state: &'static str,
    error: Option<&str>,
) -> Result<()> {
    tx.execute(
        "UPDATE redaction_runs SET state = $2, error = $3, finished_at = clock_timestamp(),
                finished_lsn = pg_current_wal_lsn()
          WHERE id = $1",
        &[&id, &state, &error],
    )
    .await?;
    audit(
        tx,
        &Principal::System,
        match state {
            "completed" => "redaction.run.completed",
            "cancelled" => "redaction.run.stopped",
            _ => "redaction.run.failed",
        },
        json!({"run": id, "error": error}),
    )
    .await
}

async fn fail(tx: &impl GenericClient, id: Uuid, why: &str) -> Result<()> {
    finish(tx, id, "failed", Some(why)).await
}

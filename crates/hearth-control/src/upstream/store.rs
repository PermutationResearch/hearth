//! Grants and syncs (migration 66). Every state change of a claimed sync is
//! fenced by its epoch, lease owner and expected current state.
use std::time::Duration;

use deadpool_postgres::Pool;
use jiff::Timestamp;
use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;

use super::{SyncState, UpstreamRef, UpstreamUrl, object_id};
use crate::audit::{self, Event, Outcome};
use crate::db::GenericClient;
use crate::principal::Principal;
use crate::schedule::Schedule;
use crate::{Error, Result};

/// Scheduled syncs at most every five minutes.
const MIN_INTERVAL_SECS: i64 = 300;
const ACTIVE: &str = "('pending','fetching','merging','verifying','publishing')";

fn default_check_timeout() -> i32 {
    900
}

/// A person's request for a standing grant on one of their threads.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NewGrant {
    pub upstream_url: String,
    pub upstream_ref: String,
    pub target_ref: String,
    /// Durable home-machine storage for bundles and evidence, outside the
    /// repository.
    pub artifact_root: String,
    pub checks: Vec<String>,
    #[serde(default = "default_check_timeout")]
    pub check_timeout_secs: i32,
    #[serde(default)]
    pub schedule: Option<String>,
    #[serde(default)]
    pub time_zone: Option<String>,
    /// The newest upstream commit the branch already contains, if known.
    #[serde(default)]
    pub basis: Option<String>,
}

/// What a claimed sync needs from its grant.
#[derive(Clone, Debug)]
pub struct Grant {
    pub id: Uuid,
    pub team: Uuid,
    pub machine: Uuid,
    pub user: Uuid,
    pub thread: Uuid,
    pub repository: String,
    pub artifact_root: String,
    pub upstream_url: String,
    pub upstream_ref: String,
    pub target_ref: String,
    pub checks: Vec<String>,
    pub check_timeout_secs: u64,
    pub basis: Option<String>,
}

/// A sync this process holds under a lease.
#[derive(Clone, Debug)]
pub struct Claim {
    pub sync: Uuid,
    pub epoch: i64,
    pub owner: Uuid,
    pub lease: Duration,
    pub grant: Grant,
}

/// Evidence a sync records as it goes. `None` keeps what is recorded.
#[derive(Clone, Debug, Default)]
pub struct Evidence {
    pub upstream_commit: Option<String>,
    pub basis: Option<String>,
    pub bundle_sha256: Option<String>,
    pub parent: Option<String>,
    pub candidate: Option<String>,
    pub verification_sha256: Option<String>,
    pub published_target: Option<String>,
}

pub struct UpstreamStore {
    pool: Pool,
    hosts: Vec<String>,
}

impl UpstreamStore {
    pub fn new(pool: Pool, hosts: Vec<String>) -> Self {
        Self { pool, hosts }
    }

    /// Grant standing authority to sync `thread`'s repository. Only the
    /// thread's own starter, with current edit access to its machine, can.
    pub async fn create_grant(&self, who: &Principal, thread: Uuid, new: NewGrant) -> Result<Uuid> {
        who.require_recent_sign_in("Granting upstream access")?;
        let user = person(who)?;
        let url = UpstreamUrl::parse(&new.upstream_url, &self.hosts)?;
        let upstream_ref = UpstreamRef::parse(&new.upstream_ref)?;
        if !matches!(UpstreamRef::parse(&new.target_ref)?, UpstreamRef::Branch(_)) {
            return Err(Error::Invalid(
                "the target ref is a branch: refs/heads/<name>".into(),
            ));
        }
        absolute(&new.artifact_root)?;
        validate_checks(&new.checks)?;
        if !(1..=3600).contains(&new.check_timeout_secs) {
            return Err(Error::Invalid("check_timeout_secs is 1..=3600".into()));
        }
        let zone = new.time_zone.clone().unwrap_or_else(|| "UTC".into());
        if let Some(expression) = &new.schedule {
            let schedule = Schedule::parse(expression, &zone).map_err(Error::Invalid)?;
            let next = schedule.upcoming(Timestamp::now(), 2);
            if next.len() == 2 && next[1].as_second() - next[0].as_second() < MIN_INTERVAL_SECS {
                return Err(Error::Invalid(
                    "an upstream sync schedule runs at most every five minutes".into(),
                ));
            }
        }
        if let Some(basis) = &new.basis {
            object_id(basis)?;
        }
        let mut client = self.pool.get().await?;
        let tx = client.transaction().await?;
        let row = tx
            .query_opt(
                "SELECT team_id, machine_id, started_by, workdir,
                        EXISTS(SELECT 1 FROM fleet_attempts WHERE worker_thread = $1)
                   FROM threads WHERE id = $1",
                &[&thread],
            )
            .await?
            .ok_or_else(|| Error::NotFound("no such thread".into()))?;
        let (team, machine, starter, workdir, worker): (Uuid, Uuid, Uuid, String, bool) =
            (row.get(0), row.get(1), row.get(2), row.get(3), row.get(4));
        if starter != user || worker {
            return Err(Error::Denied(
                "only the person who started this thread can grant it upstream sync".into(),
            ));
        }
        crate::fleet::store::authorize(&tx, user, team, machine, true).await?;
        absolute(&workdir)?;
        let repository = workdir.trim_end_matches('/').to_owned();
        if new.artifact_root == repository
            || new.artifact_root.starts_with(&format!("{repository}/"))
        {
            return Err(Error::Invalid(
                "the artifact root must be outside the repository".into(),
            ));
        }
        let id = Uuid::new_v4();
        tx.execute(
            "INSERT INTO upstream_grants
               (id, team_id, machine_id, user_id, thread_id, repository, artifact_root,
                upstream_url, upstream_ref, target_ref, checks, check_timeout_secs,
                schedule, time_zone, basis)
             VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15)",
            &[
                &id,
                &team,
                &machine,
                &user,
                &thread,
                &repository,
                &new.artifact_root,
                &url.as_str(),
                &upstream_ref.as_str(),
                &new.target_ref,
                &json!(new.checks),
                &new.check_timeout_secs,
                &new.schedule,
                &zone,
                &new.basis,
            ],
        )
        .await?;
        audit::record(
            &tx,
            Event {
                actor: who,
                action: "upstream.grant.create",
                outcome: Outcome::Ok,
                team: Some(team),
                machine: Some(machine),
                host: None,
                detail: json!({"grant": id, "thread": thread, "upstream": url.as_str(),
                               "ref": upstream_ref.as_str(), "target": new.target_ref}),
            },
        )
        .await?;
        tx.commit().await?;
        Ok(id)
    }

    /// Revoke a grant (once). Its person, or an instance administrator, can.
    pub async fn revoke(&self, who: &Principal, grant: Uuid) -> Result<()> {
        let mut client = self.pool.get().await?;
        let tx = client.transaction().await?;
        let row = tx
            .query_opt(
                "SELECT team_id, machine_id, user_id, revoked_at IS NOT NULL
                   FROM upstream_grants WHERE id = $1 FOR UPDATE",
                &[&grant],
            )
            .await?
            .ok_or_else(|| Error::NotFound("no such upstream grant".into()))?;
        let (team, machine, owner, revoked): (Uuid, Uuid, Uuid, bool) =
            (row.get(0), row.get(1), row.get(2), row.get(3));
        let admin = matches!(
            who,
            Principal::User {
                instance_admin: true,
                ..
            } | Principal::LocalAdmin
        );
        if who.user_id() != Some(owner) && !admin {
            return Err(Error::Denied(
                "only the grant's person can revoke it".into(),
            ));
        }
        if revoked {
            return Ok(());
        }
        tx.execute(
            "UPDATE upstream_grants SET revoked_at = clock_timestamp() WHERE id = $1",
            &[&grant],
        )
        .await?;
        audit::record(
            &tx,
            Event {
                actor: who,
                action: "upstream.grant.revoke",
                outcome: Outcome::Ok,
                team: Some(team),
                machine: Some(machine),
                host: None,
                detail: json!({"grant": grant}),
            },
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }

    /// A thread's grants, for anyone who can read its machine.
    pub async fn grants_for_thread(&self, who: &Principal, thread: Uuid) -> Result<Vec<Value>> {
        let user = person(who)?;
        let client = self.pool.get().await?;
        let row = client
            .query_opt(
                "SELECT team_id, machine_id FROM threads WHERE id = $1",
                &[&thread],
            )
            .await?
            .ok_or_else(|| Error::NotFound("no such thread".into()))?;
        crate::fleet::store::authorize(&*client, user, row.get(0), row.get(1), false).await?;
        let rows = client
            .query(
                "SELECT id, upstream_url, upstream_ref, target_ref, checks, schedule, time_zone,
                        basis, user_id, extract(epoch FROM created_at)::bigint,
                        extract(epoch FROM revoked_at)::bigint
                   FROM upstream_grants WHERE thread_id = $1 ORDER BY created_at",
                &[&thread],
            )
            .await?;
        Ok(rows
            .iter()
            .map(|r| {
                json!({"id": r.get::<_, Uuid>(0), "upstream_url": r.get::<_, String>(1),
                       "upstream_ref": r.get::<_, String>(2), "target_ref": r.get::<_, String>(3),
                       "checks": r.get::<_, Value>(4), "schedule": r.get::<_, Option<String>>(5),
                       "time_zone": r.get::<_, String>(6), "basis": r.get::<_, Option<String>>(7),
                       "runs_as": r.get::<_, Uuid>(8), "created_at": r.get::<_, i64>(9),
                       "revoked_at": r.get::<_, Option<i64>>(10)})
            })
            .collect())
    }

    /// "Sync now": the grant's person asks for one sync outside its schedule.
    pub async fn request_sync(&self, who: &Principal, grant: Uuid) -> Result<Uuid> {
        let user = person(who)?;
        let mut client = self.pool.get().await?;
        let tx = client.transaction().await?;
        let row = tx
            .query_opt(
                "SELECT team_id, machine_id, user_id, revoked_at IS NOT NULL
                   FROM upstream_grants WHERE id = $1 FOR SHARE",
                &[&grant],
            )
            .await?
            .ok_or_else(|| Error::NotFound("no such upstream grant".into()))?;
        let (team, machine, owner, revoked): (Uuid, Uuid, Uuid, bool) =
            (row.get(0), row.get(1), row.get(2), row.get(3));
        if owner != user {
            return Err(Error::Denied(
                "only the grant's person can request a sync".into(),
            ));
        }
        if revoked {
            return Err(Error::Conflict("the upstream grant is revoked".into()));
        }
        crate::fleet::store::authorize(&tx, user, team, machine, true).await?;
        let id = Uuid::new_v4();
        tx.execute(
            "INSERT INTO upstream_syncs (id, grant_id, requested_by) VALUES ($1, $2, $3)",
            &[&id, &grant, &user],
        )
        .await
        .map_err(|e| match Error::from(e) {
            Error::Conflict(_) => Error::Conflict("a sync of this grant is already running".into()),
            other => other,
        })?;
        audit::record(
            &tx,
            Event {
                actor: who,
                action: "upstream.sync.request",
                outcome: Outcome::Ok,
                team: Some(team),
                machine: Some(machine),
                host: None,
                detail: json!({"grant": grant, "sync": id}),
            },
        )
        .await?;
        tx.commit().await?;
        Ok(id)
    }

    /// A grant's recent syncs, for anyone who can read its machine.
    pub async fn syncs(&self, who: &Principal, grant: Uuid) -> Result<Vec<Value>> {
        let user = person(who)?;
        let client = self.pool.get().await?;
        let row = client
            .query_opt(
                "SELECT team_id, machine_id FROM upstream_grants WHERE id = $1",
                &[&grant],
            )
            .await?
            .ok_or_else(|| Error::NotFound("no such upstream grant".into()))?;
        crate::fleet::store::authorize(&*client, user, row.get(0), row.get(1), false).await?;
        let rows = client
            .query(
                "SELECT id, state, requested_by, extract(epoch FROM scheduled_for)::bigint,
                        upstream_commit, basis, parent, candidate, verification_sha256,
                        published_target, detail, extract(epoch FROM created_at)::bigint,
                        extract(epoch FROM finished_at)::bigint
                   FROM upstream_syncs WHERE grant_id = $1 ORDER BY created_at DESC LIMIT 50",
                &[&grant],
            )
            .await?;
        Ok(rows
            .iter()
            .map(|r| {
                json!({"id": r.get::<_, Uuid>(0), "state": r.get::<_, String>(1),
                       "requested_by": r.get::<_, Option<Uuid>>(2),
                       "scheduled_for": r.get::<_, Option<i64>>(3),
                       "upstream_commit": r.get::<_, Option<String>>(4),
                       "basis": r.get::<_, Option<String>>(5), "parent": r.get::<_, Option<String>>(6),
                       "candidate": r.get::<_, Option<String>>(7),
                       "verification_sha256": r.get::<_, Option<String>>(8),
                       "published_target": r.get::<_, Option<String>>(9),
                       "detail": r.get::<_, String>(10), "created_at": r.get::<_, i64>(11),
                       "finished_at": r.get::<_, Option<i64>>(12)})
            })
            .collect())
    }

    /// Record each active grant's latest due scheduled time, at most once per
    /// time. Missed times (the control plane was down) fire once, late. A
    /// time due while the grant's previous sync runs is recorded as skipped.
    pub async fn schedule_due(&self, now: Timestamp) -> Result<usize> {
        let client = self.pool.get().await?;
        let rows = client
            .query(
                "SELECT g.id, g.schedule, g.time_zone,
                        extract(epoch FROM coalesce(
                          (SELECT max(s.scheduled_for) FROM upstream_syncs s WHERE s.grant_id = g.id),
                          g.created_at))::bigint,
                        EXISTS(SELECT 1 FROM upstream_syncs s WHERE s.grant_id = g.id
                                 AND s.state IN ('pending','fetching','merging','verifying','publishing'))
                   FROM upstream_grants g
                  WHERE g.revoked_at IS NULL AND g.schedule IS NOT NULL",
                &[],
            )
            .await?;
        let mut recorded = 0;
        for row in rows {
            let (grant, expression, zone, last, busy): (Uuid, String, String, i64, bool) =
                (row.get(0), row.get(1), row.get(2), row.get(3), row.get(4));
            let Ok(schedule) = Schedule::parse(&expression, &zone) else {
                continue;
            };
            let Some(due) = latest_due(&schedule, last, now) else {
                continue;
            };
            let id = Uuid::new_v4();
            let inserted = if busy {
                client
                    .execute(
                        "INSERT INTO upstream_syncs (id, grant_id, scheduled_for, state, finished_at, detail)
                         VALUES ($1, $2, to_timestamp($3::bigint), 'skipped', clock_timestamp(),
                                 'the previous sync of this grant was still running')
                         ON CONFLICT DO NOTHING",
                        &[&id, &grant, &due],
                    )
                    .await?
            } else {
                client
                    .execute(
                        "INSERT INTO upstream_syncs (id, grant_id, scheduled_for)
                         VALUES ($1, $2, to_timestamp($3::bigint)) ON CONFLICT DO NOTHING",
                        &[&id, &grant, &due],
                    )
                    .await?
            };
            recorded += inserted as usize;
        }
        Ok(recorded)
    }

    /// Claim the oldest pending sync under a lease. A sync whose grant was
    /// revoked meanwhile settles as failed instead.
    pub async fn claim(&self, owner: Uuid, lease: Duration) -> Result<Option<Claim>> {
        let mut client = self.pool.get().await?;
        let tx = client.transaction().await?;
        let Some(row) = tx
            .query_opt(
                "SELECT s.id, g.id, g.team_id, g.machine_id, g.user_id, g.thread_id, g.repository,
                        g.artifact_root, g.upstream_url, g.upstream_ref, g.target_ref, g.checks,
                        g.check_timeout_secs, g.basis, g.revoked_at IS NOT NULL
                   FROM upstream_syncs s JOIN upstream_grants g ON g.id = s.grant_id
                  WHERE s.state = 'pending'
                  ORDER BY s.created_at LIMIT 1
                    FOR UPDATE OF s SKIP LOCKED",
                &[],
            )
            .await?
        else {
            return Ok(None);
        };
        let sync: Uuid = row.get(0);
        if row.get::<_, bool>(14) {
            tx.execute(
                "UPDATE upstream_syncs SET state = 'failed', finished_at = clock_timestamp(),
                        updated_at = clock_timestamp(),
                        detail = 'the upstream grant was revoked before this sync started'
                  WHERE id = $1",
                &[&sync],
            )
            .await?;
            tx.commit().await?;
            return Ok(None);
        }
        let checks: Vec<String> = serde_json::from_value(row.get::<_, Value>(11))?;
        let grant = Grant {
            id: row.get(1),
            team: row.get(2),
            machine: row.get(3),
            user: row.get(4),
            thread: row.get(5),
            repository: row.get(6),
            artifact_root: row.get(7),
            upstream_url: row.get(8),
            upstream_ref: row.get(9),
            target_ref: row.get(10),
            checks,
            check_timeout_secs: u64::try_from(row.get::<_, i32>(12)).unwrap_or(1),
            basis: row.get(13),
        };
        let seconds = lease_seconds(lease);
        let epoch: i64 = tx
            .query_one(
                "UPDATE upstream_syncs
                    SET state = 'fetching', epoch = epoch + 1, lease_owner = $2,
                        lease_expires_at = clock_timestamp() + $3::bigint * interval '1 second',
                        updated_at = clock_timestamp()
                  WHERE id = $1 RETURNING epoch",
                &[&sync, &owner, &seconds],
            )
            .await?
            .get(0);
        tx.commit().await?;
        Ok(Some(Claim {
            sync,
            epoch,
            owner,
            lease,
            grant,
        }))
    }

    /// Move a held sync from `from` to the active state `to`, renewing its lease.
    pub async fn advance(
        &self,
        claim: &Claim,
        from: SyncState,
        to: SyncState,
        evidence: &Evidence,
    ) -> Result<()> {
        if from.settled() || to.settled() {
            return Err(Error::Internal(
                "advance moves between active states".into(),
            ));
        }
        let client = self.pool.get().await?;
        let n = client
            .execute(
                "UPDATE upstream_syncs
                    SET state = $5, updated_at = clock_timestamp(),
                        lease_expires_at = clock_timestamp() + $6::bigint * interval '1 second',
                        upstream_commit = coalesce($7, upstream_commit), basis = coalesce($8, basis),
                        bundle_sha256 = coalesce($9, bundle_sha256), parent = coalesce($10, parent),
                        candidate = coalesce($11, candidate),
                        verification_sha256 = coalesce($12, verification_sha256)
                  WHERE id = $1 AND epoch = $2 AND lease_owner = $3 AND state = $4
                    AND lease_expires_at > clock_timestamp()",
                &[
                    &claim.sync,
                    &claim.epoch,
                    &claim.owner,
                    &from.as_str(),
                    &to.as_str(),
                    &lease_seconds(claim.lease),
                    &evidence.upstream_commit,
                    &evidence.basis,
                    &evidence.bundle_sha256,
                    &evidence.parent,
                    &evidence.candidate,
                    &evidence.verification_sha256,
                ],
            )
            .await?;
        if n != 1 {
            return Err(Error::Conflict("the upstream sync's lease was lost".into()));
        }
        Ok(())
    }

    /// Settle a held sync. A sync that published, or found the upstream
    /// already contained, records that commit as the grant's new basis.
    pub async fn settle(
        &self,
        claim: &Claim,
        from: SyncState,
        to: SyncState,
        detail: &str,
        evidence: &Evidence,
    ) -> Result<()> {
        if from.settled() || !to.settled() || to == SyncState::Skipped {
            return Err(Error::Internal(
                "settle moves an active sync to a settled state".into(),
            ));
        }
        let detail: String = detail.chars().take(2000).collect();
        let mut client = self.pool.get().await?;
        let tx = client.transaction().await?;
        let n = tx
            .execute(
                "UPDATE upstream_syncs
                    SET state = $5, detail = $6, finished_at = clock_timestamp(),
                        updated_at = clock_timestamp(), lease_owner = NULL, lease_expires_at = NULL,
                        upstream_commit = coalesce($7, upstream_commit), basis = coalesce($8, basis),
                        bundle_sha256 = coalesce($9, bundle_sha256), parent = coalesce($10, parent),
                        candidate = coalesce($11, candidate),
                        verification_sha256 = coalesce($12, verification_sha256),
                        published_target = coalesce($13, published_target)
                  WHERE id = $1 AND epoch = $2 AND lease_owner = $3 AND state = $4",
                &[
                    &claim.sync,
                    &claim.epoch,
                    &claim.owner,
                    &from.as_str(),
                    &to.as_str(),
                    &detail,
                    &evidence.upstream_commit,
                    &evidence.basis,
                    &evidence.bundle_sha256,
                    &evidence.parent,
                    &evidence.candidate,
                    &evidence.verification_sha256,
                    &evidence.published_target,
                ],
            )
            .await?;
        if n != 1 {
            return Err(Error::Conflict("the upstream sync's lease was lost".into()));
        }
        if matches!(to, SyncState::Published | SyncState::UpToDate)
            && let Some(commit) = &evidence.upstream_commit
        {
            tx.execute(
                "UPDATE upstream_grants SET basis = $2 WHERE id = $1",
                &[&claim.grant.id, commit],
            )
            .await?;
        }
        tx.commit().await?;
        Ok(())
    }

    /// Settle syncs whose holder stopped renewing. One that was publishing is
    /// uncertain; the rest published nothing and fail.
    pub async fn expire(&self) -> Result<u64> {
        let client = self.pool.get().await?;
        Ok(client
            .execute(
                &format!(
                    "UPDATE upstream_syncs
                        SET state = CASE WHEN state = 'publishing' THEN 'uncertain' ELSE 'failed' END,
                            detail = CASE WHEN state = 'publishing'
                              THEN 'the lease expired while publishing; the outcome is unknown and was not replayed'
                              ELSE 'the lease expired while ' || state || '; nothing was published' END,
                            finished_at = clock_timestamp(), updated_at = clock_timestamp(),
                            lease_owner = NULL, lease_expires_at = NULL
                      WHERE state IN {ACTIVE} AND state <> 'pending'
                        AND lease_expires_at <= clock_timestamp()"
                ),
                &[],
            )
            .await?)
    }

    /// Whether the grant still stands (checked again before publication).
    pub async fn grant_active(&self, grant: Uuid) -> Result<bool> {
        let client = self.pool.get().await?;
        Ok(client
            .query_opt(
                "SELECT 1 FROM upstream_grants WHERE id = $1 AND revoked_at IS NULL",
                &[&grant],
            )
            .await?
            .is_some())
    }
}

fn person(who: &Principal) -> Result<Uuid> {
    who.user_id()
        .ok_or_else(|| Error::Denied("upstream sync acts for a signed-in person".into()))
}

fn lease_seconds(lease: Duration) -> i64 {
    i64::try_from(lease.as_secs()).unwrap_or(i64::MAX).max(1)
}

/// The latest scheduled time after `last` that is due by `now`.
fn latest_due(schedule: &Schedule, last: i64, now: Timestamp) -> Option<i64> {
    const WEEK: i64 = 7 * 24 * 60 * 60;
    let last_at = Timestamp::from_second(last).ok()?;
    if last_at >= now {
        return None;
    }
    // Search backward for a recent interval containing a due firing. Starting
    // one extra week earlier gives the forward walk room to cross a time-zone
    // gap or repeat before it reaches that interval.
    let mut start = now.as_second().saturating_sub(WEEK).max(last);
    loop {
        let at = Timestamp::from_second(start).ok()?;
        if schedule.next_after(at).is_some_and(|next| next <= now) {
            break;
        }
        if start == last {
            return None;
        }
        start = start.saturating_sub(WEEK).max(last);
    }
    let mut at = Timestamp::from_second(start.saturating_sub(WEEK).max(last)).ok()?;
    let mut due = None;
    while let Some(next) = schedule.next_after(at).filter(|next| *next <= now) {
        due = Some(next.as_second());
        at = next;
    }
    due
}

fn validate_checks(checks: &[String]) -> Result<()> {
    if checks.is_empty()
        || checks.len() > 16
        || checks
            .iter()
            .any(|c| c.trim().is_empty() || c.contains('\0'))
        || checks.iter().map(String::len).sum::<usize>() > 60_000
    {
        return Err(Error::Invalid(
            "a grant needs 1..=16 checks, none empty or with NUL, 60000 bytes in all".into(),
        ));
    }
    Ok(())
}

fn absolute(path: &str) -> Result<()> {
    if !path.starts_with('/')
        || path == "/"
        || path.len() > 4096
        || path.chars().any(char::is_control)
        || path.split('/').any(|part| part == "." || part == "..")
    {
        return Err(Error::Invalid("expected a normalized absolute path".into()));
    }
    Ok(())
}

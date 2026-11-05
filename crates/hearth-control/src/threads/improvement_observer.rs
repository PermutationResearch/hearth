//! An on-demand, Fleet-scoped keep-rate observation. Repository contents are
//! observed through the same person-bound home-machine transport as Fleet.
use super::*;
use crate::authz::Action;
use std::time::Duration;

const GUEST_HELPER: &str = include_str!("../improvement/keep_rate_guest.py");
const OBSERVATION_TIMEOUT: Duration = Duration::from_secs(120);
const KEEP_RATE_DETECTOR_VERSION: i32 = 1;

/// Immutable Fleet evidence for the exact published worker and registered
/// home-machine checkout. None of these fields comes from the HTTP request.
struct Evidence {
    worker: Uuid,
    coordinator: Uuid,
    repo: Uuid,
    path: String,
    target_ref: String,
    base: String,
    proposal: String,
    candidate: String,
    published_at: i64,
    observed_at: i64,
}

impl Evidence {
    fn from_row(row: &tokio_postgres::Row) -> Self {
        Self {
            worker: row.get(0),
            coordinator: row.get(1),
            repo: row.get(2),
            path: row.get(3),
            target_ref: row.get(4),
            base: row.get(5),
            proposal: row.get(6),
            candidate: row.get(7),
            published_at: row.get(8),
            observed_at: row.get(9),
        }
    }
}

// Published Fleet records are immutable and their verification receipt binds
// the proposal, parent, and resulting merge. The association anchor identifies
// the same team, canonical machine, checkout path and branch. Ordinary thread
// data and caller-provided Git identities are not evidence.
const EVIDENCE_SQL: &str = r#"SELECT p.worker_thread, r.coordinator, t.repo_id, p.repo, p.target_ref,
    a.base_head, a.proposal_head, g.candidate_head,
    floor(extract(epoch FROM g.published_at))::bigint,
    floor(extract(epoch FROM clock_timestamp()))::bigint
  FROM improvement_fleet_publications p
  JOIN fleet_integrations g ON g.id = p.integration_id
  JOIN fleet_attempts a ON a.id = g.attempt_id
  JOIN fleet_runs r ON r.id = p.run_id
  JOIN threads t ON t.id = p.worker_thread
  JOIN improvement_repositories registered ON registered.id = t.repo_id
    AND registered.team_id = p.team_id
  JOIN fleet_runs anchor ON anchor.id = registered.fleet_run_id
 WHERE p.integration_id = $1 AND p.team_id = $2
   AND g.published_at <= clock_timestamp() - interval '7 days'
   AND anchor.team_id = p.team_id AND anchor.machine_id = p.machine_id
   AND anchor.repo = p.repo AND anchor.target_ref = p.target_ref
   AND registered.default_ref = p.target_ref"#;

fn valid_oid(s: &str) -> bool {
    matches!(s.len(), 40 | 64)
        && s.bytes()
            .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
}

/// Lock the caller's membership and machine grant until the event commits,
/// so a permission revocation cannot race the remote observation's return.
async fn authorize_observer(
    tx: &impl GenericClient,
    who: &Principal,
    team: Uuid,
    machine: Uuid,
) -> Result<()> {
    use crate::authz::{self, Decision, Subject};
    let denied = || Error::Denied("keep-rate observation access was revoked".into());
    let person = who.user_id().ok_or_else(denied)?;
    let membership = tx
        .query_opt(
            "SELECT role FROM team_members WHERE team_id=$1 AND user_id=$2 FOR SHARE",
            &[&team, &person],
        )
        .await?
        .ok_or_else(denied)?;
    let grant = tx
        .query_opt(
            "SELECT role FROM machine_grants WHERE machine_id=$1 AND user_id=$2 FOR SHARE",
            &[&machine, &person],
        )
        .await?
        .ok_or_else(denied)?;
    let subject = Subject {
        team_role: Some(crate::registry::parse_team_role(
            &membership.get::<_, String>(0),
        )),
        machine_role: Some(crate::registry::parse_machine_role(
            &grant.get::<_, String>(0),
        )),
        ..Subject::default()
    };
    if authz::authorize(&subject, Action::ManageImprovement) != Decision::Allow
        || authz::authorize(&subject, Action::ViewThread) != Decision::Allow
    {
        return Err(denied());
    }
    Ok(())
}

/// Do not accept an observation unless the helper confirms the Fleet proposal
/// and returns a bounded, internally consistent result. Unavailable results
/// remain retryable and are never counted as zero.
fn checked_result(bytes: &[u8], evidence: &Evidence) -> Result<Value> {
    if bytes.len() > 4096 {
        return Err(Error::Host(
            "keep-rate helper returned excessive output".into(),
        ));
    }
    let result: Value = serde_json::from_slice(bytes)
        .map_err(|_| Error::Host("invalid keep-rate helper output".into()))?;
    if result.get("status").and_then(Value::as_str) != Some("available") {
        return Err(Error::Conflict(
            "keep-rate observation is unavailable".into(),
        ));
    }
    let origin = result
        .get("origin_commit")
        .and_then(Value::as_str)
        .unwrap_or("");
    let head = result
        .get("observed_head")
        .and_then(Value::as_str)
        .unwrap_or("");
    let kept = result.get("kept").and_then(Value::as_i64);
    let eligible = result.get("eligible_lines").and_then(Value::as_i64);
    if origin != evidence.proposal
        || !valid_oid(head)
        || result.get("method").and_then(Value::as_str) != Some("git-blame-rename-v1")
        || !matches!((kept, eligible), (Some(k), Some(e)) if e > 0 && k >= 0 && k <= e)
    {
        return Err(Error::Host(
            "invalid or unbound keep-rate observation".into(),
        ));
    }
    Ok(result)
}

impl Threads {
    /// Observe one published Fleet integration after seven days. The caller
    /// must be a team admin and have thread-view access to both the worker and
    /// coordinator; the transport also rechecks the coordinator starter's
    /// current machine access. This is on-demand and does not schedule work.
    pub async fn observe_fleet_keep_rate<R: HostRpc>(
        &self,
        control: &Control<R>,
        who: &Principal,
        team_slug: &str,
        integration: Uuid,
    ) -> Result<StoredEvent> {
        self.observe_fleet_keep_rate_with(
            control,
            who,
            team_slug,
            integration,
            None,
            |coordinator, script, request| {
                let threads = self.clone();
                async move {
                    HomeIntegrationExecutor::new(threads, coordinator)
                        .execute_with_input(&script, request, OBSERVATION_TIMEOUT)
                        .await
                }
            },
        )
        .await
    }

    /// `scheduled`: the schedule this observation runs for. Its measurement
    /// commits only while that schedule is still enabled and runs as the same
    /// person, checked under a share lock in the recording transaction.
    async fn observe_fleet_keep_rate_with<R, F, Fut>(
        &self,
        control: &Control<R>,
        who: &Principal,
        team_slug: &str,
        integration: Uuid,
        scheduled: Option<ScheduledAs>,
        execute: F,
    ) -> Result<StoredEvent>
    where
        R: HostRpc,
        F: FnOnce(Uuid, String, Vec<u8>) -> Fut,
        Fut: std::future::Future<Output = Result<crate::fleet::integration::CommandResult>>,
    {
        let team = control
            .team_for(who, team_slug, Action::ManageImprovement)
            .await?;
        let client = self.inner.pool.get().await?;
        let row = client
            .query_opt(EVIDENCE_SQL, &[&integration, &team.id])
            .await?
            .ok_or_else(|| Error::NotFound("no eligible published Fleet integration".into()))?;
        let evidence = Evidence::from_row(&row);
        drop(client);
        let worker = self
            .authorized(control, who, evidence.worker, Action::ViewThread)
            .await?;
        self.authorized(control, who, evidence.coordinator, Action::ViewThread)
            .await?;
        let fleet = self
            .inner
            .fleet_tools
            .as_ref()
            .ok_or_else(|| Error::Conflict("Fleet project policy is unavailable".into()))?;
        fleet.authorize_observation(worker.machine_id, &evidence.path)?;
        if let Some(event) = self
            .existing_keep_rate(evidence.worker, integration)
            .await?
        {
            return Ok(event);
        }
        let request = serde_json::to_vec(&json!({
            "repository": evidence.path, "base": evidence.base,
            "proposal": evidence.proposal, "candidate": evidence.candidate,
            "target_ref": evidence.target_ref,
            "published_at": evidence.published_at, "observed_at": evidence.observed_at,
        }))
        .map_err(|_| Error::Internal("cannot encode keep-rate request".into()))?;
        let script = format!(
            "for py in /run/current-system/sw/bin/python3 /usr/bin/python3; do \
             if [ -x \"$py\" ]; then exec \"$py\" -I -c {}; fi; done; exit 127",
            crate::sshexec::quote(GUEST_HELPER)
        );
        let result = execute(evidence.coordinator, script, request).await?;
        if result.status != Some(0) {
            return Err(Error::Host("keep-rate helper failed".into()));
        }
        let measured = checked_result(&result.stdout, &evidence)?;

        let mut client = self.inner.pool.get().await?;
        let tx = client.transaction().await?;
        lock(&tx, evidence.worker).await?;
        authorize_observer(&tx, who, team.id, worker.machine_id).await?;
        // Recheck the durable binding under the thread lock. The integration
        // is terminal, but the repo association and permissions can change.
        let current = tx
            .query_opt(EVIDENCE_SQL, &[&integration, &team.id])
            .await?
            .ok_or_else(|| {
                Error::Conflict("Fleet evidence or repository binding changed".into())
            })?;
        let current = Evidence::from_row(&current);
        fleet.authorize_observation(worker.machine_id, &current.path)?;
        if current.worker != evidence.worker
            || current.repo != evidence.repo
            || current.coordinator != evidence.coordinator
            || current.path != evidence.path
            || current.target_ref != evidence.target_ref
            || current.base != evidence.base
            || current.proposal != evidence.proposal
            || current.candidate != evidence.candidate
            || current.published_at != evidence.published_at
        {
            return Err(Error::Conflict(
                "Fleet evidence or repository binding changed".into(),
            ));
        }
        // A disable or reassignment that committed while the helper ran wins:
        // its result is discarded. The share lock holds off a later one until
        // this measurement commits, so the two never interleave. This checks
        // state, not history: the same person disabling and re-enabling in
        // between is not seen (no generation number; see
        // docs/operations/improvement-reporting.md).
        if let Some(scheduled) = scheduled {
            tx.query_opt(
                "SELECT 1 FROM improvement_keep_rate_schedules
                  WHERE repo_id = $1 AND runs_as = $2 AND enabled FOR SHARE",
                &[&scheduled.repo, &scheduled.runs_as],
            )
            .await?
            .ok_or_else(|| {
                Error::Conflict("the keep-rate schedule was stopped or reassigned".into())
            })?;
        }
        if let Some(row) = tx.query_opt(
            &format!("SELECT {EVENT_COLUMNS} FROM thread_events WHERE thread_id=$1 AND kind='improvement.keep_rate' AND payload->>'integration_id'=$2 ORDER BY seq LIMIT 1"),
            &[&evidence.worker, &integration.to_string()],
        ).await? {
            let existing = event_from_row(&row);
            tx.commit().await?;
            return Ok(existing);
        }
        let source = insert_event(
            &tx,
            evidence.worker,
            &Principal::System,
            "improvement.keep_rate.source",
            json!({"integration_id": integration}),
        )
        .await?;
        let event = insert_event(
            &tx,
            evidence.worker,
            &Principal::System,
            "improvement.keep_rate",
            json!({
                "integration_id": integration, "repo_id": evidence.repo,
                "origin_commit": evidence.proposal, "observed_head": measured["observed_head"],
                "published_at_unix": evidence.published_at,
                "observation_started_at_unix": evidence.observed_at,
                "observation_completed_at_unix": current.observed_at,
                "kept": measured["kept"], "eligible_lines": measured["eligible_lines"],
                "method": measured["method"], "detector_version": KEEP_RATE_DETECTOR_VERSION,
            }),
        )
        .await?;
        tx.execute("INSERT INTO improvement_signal_keys(thread_id,source_seq,signal_kind,detector_version,signal_seq) VALUES($1,$2,'improvement.keep_rate',$3,$4)",
            &[&evidence.worker, &source.seq, &KEEP_RATE_DETECTOR_VERSION, &event.seq]).await?;
        tx.commit().await?;
        self.publish(evidence.worker, Live::Event(source));
        self.publish(evidence.worker, Live::Event(event.clone()));
        Ok(event)
    }

    async fn existing_keep_rate(
        &self,
        worker: Uuid,
        integration: Uuid,
    ) -> Result<Option<StoredEvent>> {
        let client = self.inner.pool.get().await?;
        Ok(client.query_opt(
            &format!("SELECT {EVENT_COLUMNS} FROM thread_events WHERE thread_id=$1 AND kind='improvement.keep_rate' AND payload->>'integration_id'=$2 ORDER BY seq LIMIT 1"),
            &[&worker, &integration.to_string()],
        ).await?.map(|row| event_from_row(&row)))
    }
}

/// How often the control plane runs [`Threads::observe_scheduled_keep_rates`].
pub const KEEP_RATE_SWEEP_EVERY: Duration = Duration::from_secs(300);
/// Attempts per integration before the sweep stops trying; each is spaced at
/// least a day after the previous one (see `DUE_SQL`).
const SCHEDULE_MAX_ATTEMPTS: i64 = 7;
/// Observations per sweep, so one sweep cannot run away.
const SCHEDULE_PER_SWEEP: usize = 10;
/// An open attempt older than this was cut off (longer than
/// `OBSERVATION_TIMEOUT` plus the transactions around it).
const SCHEDULE_CUTOFF_SECS: i64 = 600;

// The oldest eligible integration of an enabled schedule: published at least
// seven days ago, attributed to the schedule's repository through the verified
// Fleet binding, not yet measured, no attempt open or made in the last day,
// and fewer than $1 attempts so far. A `stopped` attempt (its schedule was
// disabled or reassigned mid-observation) neither delays nor counts. The
// observation itself rechecks all of this under the worker's lock; this only
// picks a candidate.
const DUE_SQL: &str = r#"SELECT s.repo_id, s.team_id, s.runs_as, team.slug, p.integration_id
  FROM improvement_keep_rate_schedules s
  JOIN teams team ON team.id = s.team_id
  JOIN improvement_fleet_publications p ON p.team_id = s.team_id
  JOIN fleet_integrations g ON g.id = p.integration_id
 WHERE s.enabled
   AND g.published_at <= clock_timestamp() - interval '7 days'
   AND EXISTS (SELECT 1 FROM improvement_verified_thread_repositories v
                WHERE v.thread_id = p.worker_thread AND v.repo_id = s.repo_id)
   AND NOT EXISTS (SELECT 1 FROM thread_events e
                    WHERE e.thread_id = p.worker_thread AND e.kind = 'improvement.keep_rate'
                      AND e.payload->>'integration_id' = p.integration_id::text)
   AND NOT EXISTS (SELECT 1 FROM improvement_keep_rate_attempts a
                    WHERE a.integration_id = p.integration_id
                      AND (a.outcome IS NULL
                           OR (a.outcome <> 'stopped'
                               AND a.started_at > clock_timestamp() - interval '1 day')))
   AND (SELECT count(*) FROM improvement_keep_rate_attempts a
         WHERE a.integration_id = p.integration_id
           AND a.outcome IS DISTINCT FROM 'stopped') < $1
 ORDER BY g.published_at, p.integration_id
 LIMIT 1
 FOR UPDATE OF s SKIP LOCKED"#;

/// One claimed scheduled observation and its open attempt row.
struct DueObservation {
    repo: Uuid,
    team: Uuid,
    runs_as: Uuid,
    team_slug: String,
    integration: Uuid,
    attempt: i64,
}

/// The schedule an observation runs for: its measurement commits only while
/// this repository's schedule is enabled and runs as this person.
#[derive(Clone, Copy)]
struct ScheduledAs {
    repo: Uuid,
    runs_as: Uuid,
}

/// Why the sweep paused a schedule, as the schedule shows it. Deliberately
/// generic: the refusal's own text can name a machine or path the reader of
/// the schedule may not view, so it stays on the attempt row, which is shown
/// only to people who may view that machine.
const PAUSED_REASON: &str = "an observation was refused to the schedule's person \
     (team role, machine access, thread access or Fleet project policy)";

/// How a failed scheduled observation settles, and whether it pauses the
/// schedule. Like a routine's firing, a refusal would recur every time, so it
/// pauses until a person enables the schedule again; anything else is retried
/// within the attempt bounds. A schedule stopped mid-observation settles as
/// `stopped` before this is consulted.
fn scheduled_outcome(e: &Error) -> (&'static str, bool) {
    match e {
        Error::Denied(_) | Error::NotFound(_) => ("skipped_access", true),
        Error::Conflict(_) => ("unavailable", false),
        Error::Invalid(_) | Error::Host(_) => ("failed", false),
        Error::Internal(_) => ("uncertain", false),
    }
}

impl Threads {
    /// Observe the due integrations of every enabled keep-rate schedule, each
    /// as the schedule's person through the same checks as an on-demand
    /// request. Returns how many measurements were recorded.
    pub async fn observe_scheduled_keep_rates<R: HostRpc>(
        &self,
        control: &Control<R>,
    ) -> Result<usize> {
        self.observe_scheduled_keep_rates_with(control, |coordinator, script, request| {
            let threads = self.clone();
            async move {
                HomeIntegrationExecutor::new(threads, coordinator)
                    .execute_with_input(&script, request, OBSERVATION_TIMEOUT)
                    .await
            }
        })
        .await
    }

    async fn observe_scheduled_keep_rates_with<R, F, Fut>(
        &self,
        control: &Control<R>,
        execute: F,
    ) -> Result<usize>
    where
        R: HostRpc,
        F: Fn(Uuid, String, Vec<u8>) -> Fut,
        Fut: std::future::Future<Output = Result<crate::fleet::integration::CommandResult>>,
    {
        self.settle_cut_off_keep_rate_attempts().await?;
        let mut recorded = 0;
        for _ in 0..SCHEDULE_PER_SWEEP {
            let Some(due) = self.claim_due_keep_rate().await? else {
                break;
            };
            let who = Principal::User {
                id: due.runs_as,
                instance_admin: false,
            };
            match self
                .observe_fleet_keep_rate_with(
                    control,
                    &who,
                    &due.team_slug,
                    due.integration,
                    Some(ScheduledAs {
                        repo: due.repo,
                        runs_as: due.runs_as,
                    }),
                    &execute,
                )
                .await
            {
                Ok(_) => {
                    self.settle_keep_rate_attempt(due.attempt, "recorded", None)
                        .await?;
                    recorded += 1;
                }
                Err(e) => {
                    let detail: String = e.to_string().chars().take(500).collect();
                    // Disabled or reassigned while the helper ran: nothing was
                    // recorded, and the schedule stays as the person left it.
                    if !self.schedule_runs_as(&due).await? {
                        self.settle_keep_rate_attempt(due.attempt, "stopped", Some(&detail))
                            .await?;
                        continue;
                    }
                    let (outcome, pauses) = scheduled_outcome(&e);
                    self.settle_keep_rate_attempt(due.attempt, outcome, Some(&detail))
                        .await?;
                    if pauses {
                        self.pause_keep_rate_schedule(control, &due).await?;
                    }
                }
            }
        }
        Ok(recorded)
    }

    /// Take the oldest due integration and open its attempt, so no other
    /// sweeper takes it while the observation runs.
    async fn claim_due_keep_rate(&self) -> Result<Option<DueObservation>> {
        let mut client = self.inner.pool.get().await?;
        let tx = client.transaction().await?;
        let Some(row) = tx.query_opt(DUE_SQL, &[&SCHEDULE_MAX_ATTEMPTS]).await? else {
            return Ok(None);
        };
        let (repo, team, runs_as, team_slug, integration): (Uuid, Uuid, Uuid, String, Uuid) =
            (row.get(0), row.get(1), row.get(2), row.get(3), row.get(4));
        let attempt: i64 = tx
            .query_one(
                "INSERT INTO improvement_keep_rate_attempts (integration_id, repo_id, runs_as)
                 VALUES ($1, $2, $3) RETURNING id",
                &[&integration, &repo, &runs_as],
            )
            .await?
            .get(0);
        tx.commit().await?;
        Ok(Some(DueObservation {
            repo,
            team,
            runs_as,
            team_slug,
            integration,
            attempt,
        }))
    }

    async fn settle_keep_rate_attempt(
        &self,
        attempt: i64,
        outcome: &str,
        detail: Option<&str>,
    ) -> Result<()> {
        let client = self.inner.pool.get().await?;
        client
            .execute(
                "UPDATE improvement_keep_rate_attempts
                    SET outcome = $2, detail = $3, settled_at = clock_timestamp()
                  WHERE id = $1 AND outcome IS NULL",
                &[&attempt, &outcome, &detail],
            )
            .await?;
        Ok(())
    }

    /// Settle attempts a stopped sweep left open; they count toward the
    /// attempt bound and the spacing like any other.
    async fn settle_cut_off_keep_rate_attempts(&self) -> Result<()> {
        let client = self.inner.pool.get().await?;
        client
            .execute(
                &format!(
                    "UPDATE improvement_keep_rate_attempts
                        SET outcome = 'uncertain', settled_at = clock_timestamp(),
                            detail = 'the sweep stopped before this attempt settled'
                      WHERE outcome IS NULL
                        AND started_at < clock_timestamp() - interval '{SCHEDULE_CUTOFF_SECS} seconds'"
                ),
                &[],
            )
            .await?;
        Ok(())
    }

    /// Whether the claimed attempt's schedule is still enabled and runs as
    /// the same person.
    async fn schedule_runs_as(&self, due: &DueObservation) -> Result<bool> {
        let client = self.inner.pool.get().await?;
        Ok(client
            .query_opt(
                "SELECT 1 FROM improvement_keep_rate_schedules
                  WHERE repo_id = $1 AND runs_as = $2 AND enabled",
                &[&due.repo, &due.runs_as],
            )
            .await?
            .is_some())
    }

    /// Pause the schedule the refused person runs. A schedule a person
    /// re-enabled meanwhile (as someone else) stays as they left it. The
    /// refusal's text stays on the attempt row (see `PAUSED_REASON`).
    async fn pause_keep_rate_schedule<R: HostRpc>(
        &self,
        control: &Control<R>,
        due: &DueObservation,
    ) -> Result<()> {
        let mut client = self.inner.pool.get().await?;
        let tx = client.transaction().await?;
        let paused = tx
            .execute(
                "UPDATE improvement_keep_rate_schedules
                    SET enabled = false, paused_reason = $3, updated_at = clock_timestamp()
                  WHERE repo_id = $1 AND runs_as = $2 AND enabled",
                &[&due.repo, &due.runs_as, &PAUSED_REASON],
            )
            .await?;
        if paused == 1 {
            control
                .audit_in(
                    &tx,
                    &Principal::System,
                    Action::ManageImprovement,
                    crate::audit::Outcome::Ok,
                    crate::service::Target {
                        team: Some(due.team),
                        ..crate::service::Target::default()
                    },
                    json!({"repo": due.repo, "keep_rate_schedule": "paused",
                           "runs_as": due.runs_as, "attempt": due.attempt}),
                )
                .await?;
        }
        tx.commit().await?;
        Ok(())
    }
}

#[cfg(test)]
#[path = "../../tests/common/mod.rs"]
mod test_common;

#[cfg(test)]
mod tests {
    use super::*;

    fn evidence() -> Evidence {
        Evidence {
            worker: Uuid::nil(),
            coordinator: Uuid::nil(),
            repo: Uuid::nil(),
            path: "/repo".into(),
            target_ref: "refs/heads/main".into(),
            base: "a".repeat(40),
            proposal: "b".repeat(40),
            candidate: "c".repeat(40),
            published_at: 1,
            observed_at: 604_801,
        }
    }

    #[test]
    fn helper_result_must_match_verified_proposal_and_valid_counts() {
        let evidence = evidence();
        let good = json!({"status":"available", "origin_commit": evidence.proposal,
            "observed_head": "d".repeat(40), "kept": 2, "eligible_lines": 3,
            "method":"git-blame-rename-v1"});
        assert!(checked_result(good.to_string().as_bytes(), &evidence).is_ok());
        let mut wrong = good.clone();
        wrong["origin_commit"] = json!("e".repeat(40));
        assert!(checked_result(wrong.to_string().as_bytes(), &evidence).is_err());
        let mut invalid = good;
        invalid["kept"] = json!(4);
        assert!(checked_result(invalid.to_string().as_bytes(), &evidence).is_err());
    }

    #[test]
    fn unavailable_and_oversized_observations_are_not_measured() {
        let evidence = evidence();
        assert!(
            checked_result(br#"{"status":"unavailable","reason":"missing"}"#, &evidence).is_err()
        );
        assert!(checked_result(&vec![b' '; 4097], &evidence).is_err());
    }
    struct AllowedProject;
    #[async_trait::async_trait]
    impl FleetTools for AllowedProject {
        async fn command_for(&self, _: Uuid) -> Result<Option<BoundFleetCommand>> {
            Ok(None)
        }
        fn authorize_observation(&self, _: Uuid, path: &str) -> Result<()> {
            if path == "/repo" {
                Ok(())
            } else {
                Err(Error::Denied("project".into()))
            }
        }
    }
    async fn publication(w: &test_common::World, age_days: i32) -> Uuid {
        let c = w.db.connect().await;
        let host: Uuid = c
            .query_one("SELECT id FROM hosts LIMIT 1", &[])
            .await
            .unwrap()
            .get(0);
        let machine = Uuid::new_v4();
        let person = w.dave.user_id().unwrap();
        let coordinator = Uuid::new_v4();
        let worker = Uuid::new_v4();
        let run = Uuid::new_v4();
        let item = Uuid::new_v4();
        let integration = Uuid::new_v4();
        let repo = Uuid::new_v4();
        let base = "a".repeat(40);
        let proposal = "b".repeat(40);
        let candidate = "c".repeat(40);
        let manifest = "d".repeat(64);
        let bundle = "e".repeat(64);
        c.execute("INSERT INTO machines (id,team_id,name,host_id,host_machine_name,image,vcpus,mem_mib,state) VALUES ($1,$2,$3,$4,$5,'ubuntu',2,1024,'stopped')", &[&machine,&w.team.id,&format!("m{}", &machine.simple().to_string()[..8]),&host,&format!("m-{}", &machine.simple().to_string()[..12])]).await.unwrap();
        c.execute(
            "INSERT INTO machine_grants(machine_id,user_id,role) VALUES($1,$2,'owner')",
            &[&machine, &person],
        )
        .await
        .unwrap();
        c.execute("INSERT INTO threads (id,team_id,machine_id,started_by,title,model,profile_digest) VALUES ($1,$2,$3,$4,'coordinator','model','profile')", &[&coordinator,&w.team.id,&machine,&person]).await.unwrap();
        c.execute("INSERT INTO threads (id,team_id,machine_id,started_by,parent_thread_id,depth,title,model,profile_digest) VALUES ($1,$2,$3,$4,$5,1,'worker','model','profile')", &[&worker,&w.team.id,&machine,&person,&coordinator]).await.unwrap();
        let task: i64 = c.query_one("INSERT INTO machine_tasks (machine_id,team_id,title,created_by_user) VALUES ($1,$2,'task',$3) RETURNING id", &[&machine,&w.team.id,&person]).await.unwrap().get(0);
        c.execute("INSERT INTO fleet_runs (id,coordinator,team_id,machine_id,started_by,repo,target_ref,verify,max_parallel,max_attempts,timeout_secs) VALUES ($1,$2,$3,$4,$5,'/repo','refs/heads/main','[\"true\"]'::jsonb,1,1,60)", &[&run,&coordinator,&w.team.id,&machine,&person]).await.unwrap();
        c.execute(
            "INSERT INTO fleet_items (id,run_id,task_id,paths) VALUES ($1,$2,$3,ARRAY['*'])",
            &[&item, &run, &task],
        )
        .await
        .unwrap();
        let receipt =
            json!({"attempt":worker,"epoch":1,"manifest_sha256":manifest,"bundle_sha256":bundle});
        c.execute("INSERT INTO fleet_attempts (id,item_id,epoch,holder,worker_thread,lease_expires_at,state,base_head,proposal_head,receipt) VALUES ($1,$2,1,$3,$1,now(),'integrated',$4,$5,$6)", &[&worker,&item,&Uuid::new_v4(),&base,&proposal,&receipt]).await.unwrap();
        c.execute(
            "UPDATE fleet_items SET active_attempt=$2,state='integrated' WHERE id=$1",
            &[&item, &worker],
        )
        .await
        .unwrap();
        let verification = json!({"status":0,"candidate":{"commit":candidate,"parent":base,"proposal":{"head":proposal,"base":base,"attempt":worker,"epoch":1},"manifest_sha256":manifest,"bundle_sha256":bundle}});
        c.execute("INSERT INTO fleet_integrations (id,attempt_id,operation_id,generation,expected_head,candidate_head,state,verification,published_at) VALUES ($1,$2,$3,1,$4,$5,'published',$6,clock_timestamp()-make_interval(days => $7))", &[&integration,&worker,&Uuid::new_v4(),&base,&candidate,&verification,&age_days]).await.unwrap();
        c.execute("INSERT INTO improvement_repositories(id,team_id,repo_key,default_ref,created_by,fleet_run_id) VALUES($1,$2,'repo','refs/heads/main',$3,$4)", &[&repo,&w.team.id,&person,&run]).await.unwrap();
        c.execute(
            "UPDATE threads SET repo_id=$2 WHERE id=$1",
            &[&worker, &repo],
        )
        .await
        .unwrap();
        drop(c);
        integration
    }

    #[tokio::test]
    async fn mocked_transport_records_one_reported_measurement() {
        use std::sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        };
        let w = test_common::World::new().await;
        let integration = publication(&w, 8).await;
        let threads = Threads::new(
            w.db.pool.clone(),
            crate::models::Models::default(),
            Duration::from_secs(30),
        )
        .with_fleet_tools(Arc::new(AllowedProject));
        let calls = Arc::new(AtomicUsize::new(0));
        let execute = |_: Uuid, _: String, request: Vec<u8>| {
            let calls = calls.clone();
            async move {
                calls.fetch_add(1, Ordering::SeqCst);
                let request: serde_json::Value = serde_json::from_slice(&request).unwrap();
                let response = json!({"status":"available","origin_commit":request["proposal"],"observed_head":"d".repeat(40),"kept":2,"eligible_lines":3,"method":"git-blame-rename-v1"});
                Ok(crate::fleet::integration::CommandResult {
                    status: Some(0),
                    stdout: serde_json::to_vec(&response).unwrap(),
                    stderr: Vec::new(),
                })
            }
        };
        let first = threads
            .observe_fleet_keep_rate_with(&w.control, &w.dave, "acme", integration, None, execute)
            .await
            .unwrap();
        let second = threads
            .observe_fleet_keep_rate_with(&w.control, &w.dave, "acme", integration, None, execute)
            .await
            .unwrap();
        assert_eq!(first.seq, second.seq);
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        let c = w.db.connect().await;
        let row = c.query_one("SELECT repo_id,kept,eligible_lines,thread_id FROM improvement_signal_observations WHERE signal_kind='improvement.keep_rate'", &[]).await.unwrap();
        let repo: Uuid = row.get(0);
        assert_eq!(row.get::<_, i64>(1), 2);
        assert_eq!(row.get::<_, i64>(2), 3);
        let worker: Uuid = row.get(3);
        let row = c.query_one("SELECT count(*) FILTER (WHERE kind='improvement.keep_rate.source'),count(*) FILTER (WHERE kind='improvement.keep_rate') FROM thread_events WHERE thread_id=$1", &[&worker]).await.unwrap();
        assert_eq!(row.get::<_, i64>(0), 1);
        assert_eq!(row.get::<_, i64>(1), 1);
        assert_eq!(
            c.query_one(
                "SELECT count(*) FROM improvement_signal_keys WHERE thread_id=$1",
                &[&worker]
            )
            .await
            .unwrap()
            .get::<_, i64>(0),
            1
        );
        let week: String = c.query_one("SELECT to_char(date_trunc('week',clock_timestamp() AT TIME ZONE 'UTC'),'YYYY-MM-DD') || 'T00:00:00Z'", &[]).await.unwrap().get(0);
        let report = w
            .control
            .weekly_report(&w.dave, "acme", repo, &week)
            .await
            .unwrap();
        assert_eq!(report["keep_rate"][0]["observations"], 1);
        assert_eq!(report["keep_rate"][0]["kept_lines"], 2);
        assert_eq!(report["keep_rate"][0]["eligible_lines"], 3);
        drop(c);
        drop(threads);
        w.db.drop_db().await;
    }

    #[test]
    fn scheduled_refusals_pause_and_other_failures_retry() {
        assert_eq!(
            scheduled_outcome(&Error::Denied("x".into())),
            ("skipped_access", true)
        );
        assert_eq!(
            scheduled_outcome(&Error::NotFound("x".into())),
            ("skipped_access", true)
        );
        assert_eq!(
            scheduled_outcome(&Error::Conflict("x".into())),
            ("unavailable", false)
        );
        assert_eq!(
            scheduled_outcome(&Error::Host("x".into())),
            ("failed", false)
        );
        assert_eq!(
            scheduled_outcome(&Error::Internal("x".into())),
            ("uncertain", false)
        );
    }

    fn scheduled_threads(w: &test_common::World) -> Threads {
        Threads::new(
            w.db.pool.clone(),
            crate::models::Models::default(),
            Duration::from_secs(30),
        )
        .with_fleet_tools(std::sync::Arc::new(AllowedProject))
    }

    /// Enable the schedule of the publication's repository as Dave.
    async fn schedule(w: &test_common::World, integration: Uuid) -> Uuid {
        let c = w.db.connect().await;
        let repo: Uuid = c
            .query_one(
                "SELECT t.repo_id FROM fleet_integrations g
                   JOIN fleet_attempts a ON a.id = g.attempt_id
                   JOIN threads t ON t.id = a.worker_thread WHERE g.id = $1",
                &[&integration],
            )
            .await
            .unwrap()
            .get(0);
        drop(c);
        w.control
            .set_keep_rate_schedule(&w.dave, "acme", repo, true)
            .await
            .unwrap();
        repo
    }

    /// The attempts of one integration, oldest first: (outcome, runs_as).
    async fn attempts(w: &test_common::World, integration: Uuid) -> Vec<(Option<String>, Uuid)> {
        let c = w.db.connect().await;
        c.query(
            "SELECT outcome, runs_as FROM improvement_keep_rate_attempts
              WHERE integration_id = $1 ORDER BY id",
            &[&integration],
        )
        .await
        .unwrap()
        .iter()
        .map(|row| (row.get(0), row.get(1)))
        .collect()
    }

    #[tokio::test]
    async fn scheduled_sweep_records_once_as_the_schedule_person() {
        use std::sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        };
        let w = test_common::World::new().await;
        let integration = publication(&w, 8).await;
        let repo = schedule(&w, integration).await;
        let threads = scheduled_threads(&w);
        let calls = Arc::new(AtomicUsize::new(0));
        let execute = |_: Uuid, _: String, request: Vec<u8>| {
            let calls = calls.clone();
            async move {
                calls.fetch_add(1, Ordering::SeqCst);
                let request: serde_json::Value = serde_json::from_slice(&request).unwrap();
                let response = json!({"status":"available","origin_commit":request["proposal"],"observed_head":"d".repeat(40),"kept":2,"eligible_lines":3,"method":"git-blame-rename-v1"});
                Ok(crate::fleet::integration::CommandResult {
                    status: Some(0),
                    stdout: serde_json::to_vec(&response).unwrap(),
                    stderr: Vec::new(),
                })
            }
        };
        let first = threads
            .observe_scheduled_keep_rates_with(&w.control, execute)
            .await
            .unwrap();
        let second = threads
            .observe_scheduled_keep_rates_with(&w.control, execute)
            .await
            .unwrap();
        assert_eq!(
            (first, second),
            (1, 0),
            "a measured integration is not due again"
        );
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        let dave = w.dave.user_id().unwrap();
        assert_eq!(
            attempts(&w, integration).await,
            vec![(Some("recorded".to_owned()), dave)]
        );
        let c = w.db.connect().await;
        let measured: i64 = c
            .query_one(
                "SELECT count(*) FROM improvement_signal_observations
                  WHERE signal_kind = 'improvement.keep_rate' AND repo_id = $1",
                &[&repo],
            )
            .await
            .unwrap()
            .get(0);
        assert_eq!(measured, 1);
        drop(c);
        drop(threads);
        w.db.drop_db().await;
    }

    // A published integration is immutable (fleet_history_rules, 0052), so
    // each age is its own fixture rather than an aged-in-place row.
    #[tokio::test]
    async fn scheduled_sweep_skips_publications_younger_than_seven_days() {
        use std::sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        };
        let w = test_common::World::new().await;
        let young = publication(&w, 6).await;
        schedule(&w, young).await;
        let threads = scheduled_threads(&w);
        let calls = Arc::new(AtomicUsize::new(0));
        let execute = |_: Uuid, _: String, request: Vec<u8>| {
            let calls = calls.clone();
            async move {
                calls.fetch_add(1, Ordering::SeqCst);
                available(&request)
            }
        };
        assert_eq!(
            threads
                .observe_scheduled_keep_rates_with(&w.control, execute)
                .await
                .unwrap(),
            0
        );
        assert_eq!(calls.load(Ordering::SeqCst), 0, "six days is not due");
        assert!(attempts(&w, young).await.is_empty());
        assert_eq!(keep_rate_events(&w).await, 0);
        drop(threads);
        w.db.drop_db().await;
    }

    #[tokio::test]
    async fn scheduled_sweep_spaces_unavailable_retries_a_day_apart() {
        use std::sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        };
        let w = test_common::World::new().await;
        let aged = publication(&w, 8).await;
        schedule(&w, aged).await;
        let threads = scheduled_threads(&w);
        let calls = Arc::new(AtomicUsize::new(0));
        let execute = |_: Uuid, _: String, _: Vec<u8>| {
            let calls = calls.clone();
            async move {
                calls.fetch_add(1, Ordering::SeqCst);
                Ok(crate::fleet::integration::CommandResult {
                    status: Some(0),
                    stdout: br#"{"status":"unavailable","reason":"missing"}"#.to_vec(),
                    stderr: Vec::new(),
                })
            }
        };
        for _ in 0..2 {
            threads
                .observe_scheduled_keep_rates_with(&w.control, execute)
                .await
                .unwrap();
        }
        assert_eq!(
            calls.load(Ordering::SeqCst),
            1,
            "an unavailable result waits a day"
        );
        let dave = w.dave.user_id().unwrap();
        assert_eq!(
            attempts(&w, aged).await,
            vec![(Some("unavailable".to_owned()), dave)]
        );
        drop(threads);
        w.db.drop_db().await;
    }

    #[tokio::test]
    async fn scheduled_sweep_pauses_when_the_person_loses_access() {
        let w = test_common::World::new().await;
        let integration = publication(&w, 8).await;
        let repo = schedule(&w, integration).await;
        let dave = w.dave.user_id().unwrap();
        let c = w.db.connect().await;
        c.execute("DELETE FROM machine_grants WHERE user_id = $1", &[&dave])
            .await
            .unwrap();
        drop(c);
        let threads = scheduled_threads(&w);
        let execute = |_: Uuid, _: String, request: Vec<u8>| async move {
            let request: serde_json::Value = serde_json::from_slice(&request).unwrap();
            let response = json!({"status":"available","origin_commit":request["proposal"],"observed_head":"d".repeat(40),"kept":2,"eligible_lines":3,"method":"git-blame-rename-v1"});
            Ok(crate::fleet::integration::CommandResult {
                status: Some(0),
                stdout: serde_json::to_vec(&response).unwrap(),
                stderr: Vec::new(),
            })
        };
        assert_eq!(
            threads
                .observe_scheduled_keep_rates_with(&w.control, execute)
                .await
                .unwrap(),
            0
        );
        assert_eq!(
            attempts(&w, integration).await,
            vec![(Some("skipped_access".to_owned()), dave)]
        );
        let c = w.db.connect().await;
        let row = c
            .query_one(
                "SELECT enabled, paused_reason IS NOT NULL FROM improvement_keep_rate_schedules
                  WHERE repo_id = $1",
                &[&repo],
            )
            .await
            .unwrap();
        assert!(!row.get::<_, bool>(0), "a refused schedule is paused");
        assert!(row.get::<_, bool>(1), "and says why");
        let recorded: i64 = c
            .query_one(
                "SELECT count(*) FROM thread_events WHERE kind = 'improvement.keep_rate'",
                &[],
            )
            .await
            .unwrap()
            .get(0);
        assert_eq!(recorded, 0);
        drop(c);
        drop(threads);
        w.db.drop_db().await;
    }

    fn available(request: &[u8]) -> Result<crate::fleet::integration::CommandResult> {
        let request: serde_json::Value = serde_json::from_slice(request).unwrap();
        let response = json!({"status":"available","origin_commit":request["proposal"],"observed_head":"d".repeat(40),"kept":2,"eligible_lines":3,"method":"git-blame-rename-v1"});
        Ok(crate::fleet::integration::CommandResult {
            status: Some(0),
            stdout: serde_json::to_vec(&response).unwrap(),
            stderr: Vec::new(),
        })
    }

    async fn keep_rate_events(w: &test_common::World) -> i64 {
        let c = w.db.connect().await;
        c.query_one(
            "SELECT count(*) FROM thread_events WHERE kind = 'improvement.keep_rate'",
            &[],
        )
        .await
        .unwrap()
        .get(0)
    }

    #[tokio::test]
    async fn disabling_during_an_observation_discards_its_result() {
        let w = test_common::World::new().await;
        let integration = publication(&w, 8).await;
        let repo = schedule(&w, integration).await;
        let threads = scheduled_threads(&w);
        // The person disables the schedule while the helper runs remotely.
        let control = &w.control;
        let dave = &w.dave;
        let execute = |_: Uuid, _: String, request: Vec<u8>| async move {
            control
                .set_keep_rate_schedule(dave, "acme", repo, false)
                .await
                .unwrap();
            available(&request)
        };
        assert_eq!(
            threads
                .observe_scheduled_keep_rates_with(&w.control, execute)
                .await
                .unwrap(),
            0
        );
        let dave_id = w.dave.user_id().unwrap();
        assert_eq!(
            attempts(&w, integration).await,
            vec![(Some("stopped".to_owned()), dave_id)]
        );
        assert_eq!(keep_rate_events(&w).await, 0, "the result was discarded");
        let schedule = w
            .control
            .keep_rate_schedule(&w.dave, "acme", repo)
            .await
            .unwrap();
        assert_eq!(schedule["schedule"]["enabled"], false);
        assert!(
            schedule["schedule"]["paused_reason"].is_null(),
            "a stop is the person's, not a pause"
        );
        drop(threads);
        w.db.drop_db().await;
    }

    #[tokio::test]
    async fn reassigning_during_an_observation_hands_the_next_attempt_to_the_new_person() {
        let w = test_common::World::new().await;
        let integration = publication(&w, 8).await;
        let repo = schedule(&w, integration).await;
        let threads = scheduled_threads(&w);
        let alice_id = w.alice.user_id().unwrap();
        let db = &w.db;
        // Another person takes the schedule over mid-observation. Alice is an
        // ordinary member, so her own observation is then refused.
        let execute = |_: Uuid, _: String, request: Vec<u8>| async move {
            let c = db.connect().await;
            c.execute(
                "UPDATE improvement_keep_rate_schedules SET runs_as = $2, updated_by = $2
                  WHERE repo_id = $1",
                &[&repo, &alice_id],
            )
            .await
            .unwrap();
            available(&request)
        };
        assert_eq!(
            threads
                .observe_scheduled_keep_rates_with(&w.control, execute)
                .await
                .unwrap(),
            0
        );
        let dave_id = w.dave.user_id().unwrap();
        assert_eq!(
            attempts(&w, integration).await,
            vec![
                (Some("stopped".to_owned()), dave_id),
                (Some("skipped_access".to_owned()), alice_id),
            ],
            "a stopped attempt neither waits a day nor keeps the old person's authority"
        );
        assert_eq!(keep_rate_events(&w).await, 0);
        drop(threads);
        w.db.drop_db().await;
    }

    #[tokio::test]
    async fn the_schedule_status_hides_attempts_on_machines_the_reader_cannot_view() {
        let w = test_common::World::new().await;
        let integration = publication(&w, 8).await;
        let repo = schedule(&w, integration).await;
        let threads = scheduled_threads(&w);
        let execute = |_: Uuid, _: String, _: Vec<u8>| async move {
            Ok(crate::fleet::integration::CommandResult {
                status: Some(0),
                stdout: br#"{"status":"unavailable","reason":"missing"}"#.to_vec(),
                stderr: Vec::new(),
            })
        };
        threads
            .observe_scheduled_keep_rates_with(&w.control, execute)
            .await
            .unwrap();
        // Alice becomes a team administrator without any machine grant.
        let alice_id = w.alice.user_id().unwrap();
        let c = w.db.connect().await;
        c.execute(
            "UPDATE team_members SET role = 'admin' WHERE team_id = $1 AND user_id = $2",
            &[&w.team.id, &alice_id],
        )
        .await
        .unwrap();
        drop(c);

        let dave = w
            .control
            .keep_rate_schedule(&w.dave, "acme", repo)
            .await
            .unwrap();
        assert_eq!(dave["attempts"].as_array().unwrap().len(), 1);
        assert_eq!(dave["attempts"][0]["integration_id"], json!(integration));
        assert!(dave["attempts"][0].get("visible").is_none());
        assert_eq!(dave["attempts_not_shown"], 0);

        let alice = w
            .control
            .keep_rate_schedule(&w.alice, "acme", repo)
            .await
            .unwrap();
        assert_eq!(alice["attempts"], json!([]));
        assert_eq!(alice["attempts_not_shown"], 1);
        let text = alice.to_string();
        assert!(
            !text.contains(&integration.to_string()) && !text.contains("unavailable"),
            "no integration or error detail from an unviewable machine: {text}"
        );
        drop(threads);
        w.db.drop_db().await;
    }
}

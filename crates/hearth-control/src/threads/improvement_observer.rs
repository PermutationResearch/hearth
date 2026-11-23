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

    /// [`Self::observe_fleet_keep_rate`] with the home-machine transport
    /// replaced, so tests can drive every check around it without a guest.
    /// Hidden from the documented API; the HTTP route never reaches it.
    #[doc(hidden)]
    pub async fn observe_fleet_keep_rate_with<R, F, Fut>(
        &self,
        control: &Control<R>,
        who: &Principal,
        team_slug: &str,
        integration: Uuid,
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
}

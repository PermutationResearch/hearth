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

    async fn observe_fleet_keep_rate_with<R, F, Fut>(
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
            .observe_fleet_keep_rate_with(&w.control, &w.dave, "acme", integration, execute)
            .await
            .unwrap();
        let second = threads
            .observe_fleet_keep_rate_with(&w.control, &w.dave, "acme", integration, execute)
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
}

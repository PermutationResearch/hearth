//! PostgreSQL owns fleet admission and attempt authority between worker turns.
use super::integration::{ArtifactReceipt, Proposal, manifest_digest};
use crate::db::GenericClient;
use crate::principal::Principal;
use crate::tasks::{self, Actor, Scope};
use crate::{Error, Result};
use deadpool_postgres::Pool;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NewFleet {
    pub coordinator: Uuid,
    pub repo: String,
    pub target_ref: String,
    pub verify: Vec<String>,
    pub max_parallel: i32,
    pub max_attempts: i32,
    pub timeout_secs: i32,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Attempt {
    pub id: Uuid,
    pub item: Uuid,
    pub run: Uuid,
    pub task: i64,
    pub epoch: i64,
    pub holder: Uuid,
    pub paths: Vec<String>,
}
#[derive(Clone)]
pub struct FleetStore {
    pub(super) pool: Pool,
}
impl FleetStore {
    pub fn new(pool: Pool) -> Self {
        Self { pool }
    }
    pub async fn create(&self, who: &Principal, new: NewFleet) -> Result<Uuid> {
        validate_new(&new)?;
        let user = person(who)?;
        let mut client = self.pool.get().await?;
        let tx = client.transaction().await?;
        let row = tx
            .query_opt(
                "SELECT team_id,machine_id,started_by FROM threads WHERE id=$1 FOR UPDATE",
                &[&new.coordinator],
            )
            .await?
            .ok_or_else(|| Error::NotFound("coordinator thread not found".into()))?;
        let team: Uuid = row.get(0);
        let machine: Uuid = row.get(1);
        if row.get::<_, Uuid>(2) != user {
            return Err(Error::Denied("coordinate your own thread".into()));
        }
        authorize(&tx, user, team, machine, true).await?;
        let id = Uuid::new_v4();
        tx.execute("INSERT INTO fleet_runs(id,coordinator,team_id,machine_id,started_by,repo,target_ref,verify,max_parallel,max_attempts,timeout_secs) VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11)",
            &[&id,&new.coordinator,&team,&machine,&user,&new.repo,&new.target_ref,&json!(new.verify),&new.max_parallel,&new.max_attempts,&new.timeout_secs]).await?;
        event(
            &tx,
            id,
            None,
            "created",
            json!({"coordinator":new.coordinator}),
        )
        .await?;
        tx.commit().await?;
        Ok(id)
    }
    pub async fn enqueue(
        &self,
        who: &Principal,
        run: Uuid,
        task: i64,
        paths: Vec<String>,
    ) -> Result<Uuid> {
        validate_paths(&paths)?;
        let mut client = self.pool.get().await?;
        let tx = client.transaction().await?;
        let scope = run_scope(&tx, run, Some(who), true).await?;
        let row=tx.query_opt("SELECT status,claimed_by FROM machine_tasks WHERE id=$1 AND machine_id=$2 AND team_id=$3 FOR UPDATE", &[&task,&scope.machine,&scope.team]).await?
            .ok_or_else(|| Error::NotFound("task not found on fleet machine".into()))?;
        if row.get::<_, String>(0) != "open" || row.get::<_, Option<Uuid>>(1).is_some() {
            return Err(Error::Conflict(
                "only open unclaimed tasks can enter a fleet".into(),
            ));
        }
        let id = Uuid::new_v4();
        tx.execute(
            "INSERT INTO fleet_items(id,run_id,task_id,paths) VALUES($1,$2,$3,$4)",
            &[&id, &run, &task, &paths],
        )
        .await?;
        event(
            &tx,
            run,
            None,
            "enqueued",
            json!({"task":task,"item":id,"paths":paths}),
        )
        .await?;
        tx.commit().await?;
        Ok(id)
    }
    /// Admission serializes runs targeting this canonical repository.
    pub async fn claim_next(
        &self,
        run: Uuid,
        holder: Uuid,
        lease_secs: i32,
    ) -> Result<Option<Attempt>> {
        self.claim_next_bounded(run, holder, lease_secs, 32).await
    }
    pub async fn claim_next_bounded(
        &self,
        run: Uuid,
        holder: Uuid,
        lease_secs: i32,
        global_cap: i32,
    ) -> Result<Option<Attempt>> {
        if !(1..=32).contains(&global_cap) {
            return Err(Error::Invalid("global fleet capacity is 1..=32".into()));
        }
        if holder.is_nil() || !(3..=300).contains(&lease_secs) {
            return Err(Error::Invalid(
                "fleet lease requires holder and 3..=300 seconds".into(),
            ));
        }
        let mut client = self.pool.get().await?;
        let tx = client.transaction().await?;
        let scope = run_scope(&tx, run, None, true).await?;
        tx.query_one(
            "SELECT pg_advisory_xact_lock(hashtextextended('hearth-fleet-global-capacity',0))",
            &[],
        )
        .await?;
        let global:i64=tx.query_one("SELECT count(*) FROM fleet_items WHERE state IN ('provisioning','executing','submitted','verifying','uncertain') AND NOT EXISTS(SELECT 1 FROM fleet_environments e WHERE e.attempt_id=fleet_items.active_attempt AND e.joined AND e.state IN ('stopped','destroying','destroyed'))", &[]).await?.get(0);
        if global >= i64::from(global_cap) {
            return Ok(None);
        }
        let row = tx
            .query_one(
                "SELECT repo,max_parallel FROM fleet_runs WHERE id=$1",
                &[&run],
            )
            .await?;
        let repo: String = row.get(0);
        let cap: i32 = row.get(1);
        let key = format!("{}:{repo}", scope.machine);
        tx.query_one(
            "SELECT pg_advisory_xact_lock(hashtextextended($1,0))",
            &[&key],
        )
        .await?;
        let active:i64=tx.query_one("SELECT count(*) FROM fleet_items WHERE run_id=$1 AND state IN ('provisioning','executing','submitted','verifying','uncertain') AND NOT EXISTS(SELECT 1 FROM fleet_environments e WHERE e.attempt_id=fleet_items.active_attempt AND e.joined AND e.state IN ('stopped','destroying','destroyed'))", &[&run]).await?.get(0);
        if active >= i64::from(cap) {
            return Ok(None);
        }
        let held=tx.query("SELECT i.paths FROM fleet_items i JOIN fleet_runs r ON r.id=i.run_id WHERE r.machine_id=$1 AND r.repo=$2 AND i.state IN ('provisioning','executing','submitted','verifying','uncertain')", &[&scope.machine,&repo]).await?;
        let held: Vec<Vec<String>> = held.iter().map(|r| r.get(0)).collect();
        let candidates=tx.query("SELECT i.id,i.task_id,i.paths FROM fleet_items i JOIN machine_tasks t ON t.id=i.task_id WHERE i.run_id=$1 AND i.state='queued' AND t.status='open' AND NOT EXISTS(SELECT 1 FROM task_links l JOIN machine_tasks b ON b.id=l.blocked_by WHERE l.task_id=t.id AND b.status<>'done') ORDER BY i.task_id FOR UPDATE OF i", &[&run]).await?;
        for row in candidates {
            let paths: Vec<String> = row.get(2);
            if held.iter().any(|other| scopes_overlap(&paths, other)) {
                continue;
            }
            let item: Uuid = row.get(0);
            let task: i64 = row.get(1);
            let id = Uuid::new_v4();
            let epoch: i64 = tx
                .query_one(
                    "SELECT coalesce(max(epoch),0)+1 FROM fleet_attempts WHERE item_id=$1",
                    &[&item],
                )
                .await?
                .get(0);
            let max: i32 = tx
                .query_one("SELECT max_attempts FROM fleet_runs WHERE id=$1", &[&run])
                .await?
                .get(0);
            if epoch > i64::from(max) {
                continue;
            }
            tx.execute("INSERT INTO fleet_attempts(id,item_id,epoch,holder,lease_expires_at) VALUES($1,$2,$3,$4,clock_timestamp()+make_interval(secs=>$5::integer))", &[&id,&item,&epoch,&holder,&lease_secs]).await?;
            tx.execute(
                "UPDATE fleet_items SET active_attempt=$2,state='provisioning' WHERE id=$1",
                &[&item, &id],
            )
            .await?;
            event(
                &tx,
                run,
                Some(id),
                "claimed",
                json!({"task":task,"epoch":epoch,"holder":holder}),
            )
            .await?;
            tx.commit().await?;
            return Ok(Some(Attempt {
                id,
                item,
                run,
                task,
                epoch,
                holder,
                paths,
            }));
        }
        tx.commit().await?;
        Ok(None)
    }
    pub async fn renew(&self, lease: &Attempt, seconds: i32) -> Result<()> {
        if !(3..=300).contains(&seconds) {
            return Err(Error::Invalid("lease is 3..=300 seconds".into()));
        }
        let mut client = self.pool.get().await?;
        let tx = client.transaction().await?;
        check_lease(&tx, lease).await?;
        tx.execute("UPDATE fleet_attempts SET lease_expires_at=clock_timestamp()+make_interval(secs=>$2::integer) WHERE id=$1", &[&lease.id,&seconds]).await?;
        tx.commit().await?;
        Ok(())
    }
    /// Commit provisioning intent before the backend receives a create request.
    pub async fn reserve_environment(
        &self,
        lease: &Attempt,
        backend: &str,
        name: &str,
    ) -> Result<Uuid> {
        if !matches!(backend, "local" | "heartbox") || name.is_empty() || name.len() > 200 {
            return Err(Error::Invalid("invalid worker environment".into()));
        }
        let mut client = self.pool.get().await?;
        let tx = client.transaction().await?;
        check_lease(&tx, lease).await?;
        let id = Uuid::new_v4();
        tx.execute("INSERT INTO fleet_environments(attempt_id,backend,operation_id,ownership_name) VALUES($1,$2,$3,$4)", &[&lease.id,&backend,&id,&name]).await?;
        event(
            &tx,
            lease.run,
            Some(lease.id),
            "environment.intent",
            json!({"operation":id,"name":name}),
        )
        .await?;
        tx.commit().await?;
        Ok(id)
    }
    /// Seal the installation mapping before any provisioning effect.
    pub async fn bind_environment(&self, lease: &Attempt, fingerprint: &str) -> Result<()> {
        validate_binding(fingerprint)?;
        let mut c = self.pool.get().await?;
        let tx = c.transaction().await?;
        check_lease(&tx, lease).await?;
        let environment = tx.query_opt(
            "SELECT state,job_id,resource_id FROM fleet_environments WHERE attempt_id=$1 FOR UPDATE", &[&lease.id]
        ).await?.ok_or_else(|| Error::Conflict("environment intent is not reserved".into()))?;
        let prior = tx.query("SELECT detail->>'sha256' FROM fleet_events WHERE attempt_id=$1 AND kind='environment.binding'", &[&lease.id]).await?;
        if !prior.is_empty() {
            if prior.len() != 1
                || prior[0].get::<_, Option<String>>(0).as_deref() != Some(fingerprint)
            {
                return Err(Error::Conflict(
                    "attempt installation binding is immutable".into(),
                ));
            }
        } else {
            if environment.get::<_, String>(0) != "creating"
                || environment.get::<_, Option<String>>(1).is_some()
                || environment.get::<_, Option<String>>(2).is_some()
            {
                return Err(Error::Conflict(
                    "bind the environment before provisioning".into(),
                ));
            }
            event(
                &tx,
                lease.run,
                Some(lease.id),
                "environment.binding",
                json!({"sha256":fingerprint}),
            )
            .await?;
        }
        tx.commit().await?;
        Ok(())
    }
    /// Historical identity is allowed for cleanup after revocation/lease expiry.
    /// Callers still prove current authority separately before new task effects.
    pub async fn ensure_environment_binding(
        &self,
        lease: &Attempt,
        fingerprint: &str,
    ) -> Result<()> {
        validate_binding(fingerprint)?;
        let c = self.pool.get().await?;
        let rows = c.query(
            "SELECT e.detail->>'sha256' FROM fleet_events e JOIN fleet_attempts a ON a.id=e.attempt_id JOIN fleet_items i ON i.id=a.item_id WHERE a.id=$1 AND a.epoch=$2 AND a.holder=$3 AND a.item_id=$4 AND i.run_id=$5 AND e.kind='environment.binding'",
            &[&lease.id,&lease.epoch,&lease.holder,&lease.item,&lease.run]
        ).await?;
        if rows.len() != 1 || rows[0].get::<_, Option<String>>(0).as_deref() != Some(fingerprint) {
            return Err(Error::Conflict("attempt does not match this installation binding; restore its qualified configuration before reconciliation".into()));
        }
        Ok(())
    }
    pub async fn environment_ready(
        &self,
        lease: &Attempt,
        job: &str,
        resource: &str,
        base: &str,
    ) -> Result<()> {
        validate_hash(base)?;
        if job.is_empty() || resource.is_empty() || job.len() > 200 || resource.len() > 200 {
            return Err(Error::Invalid("invalid backend resource identity".into()));
        }
        let mut client = self.pool.get().await?;
        let tx = client.transaction().await?;
        check_lease(&tx, lease).await?;
        let changed=tx.execute("UPDATE fleet_environments SET job_id=$2,resource_id=$3,state='ready',updated_at=clock_timestamp() WHERE attempt_id=$1 AND state='creating'", &[&lease.id,&job,&resource]).await?;
        if changed != 1 {
            return Err(Error::Conflict(
                "worker environment is not awaiting creation".into(),
            ));
        }
        let count=tx.execute("UPDATE fleet_attempts SET base_head=$2,state='executing' WHERE id=$1 AND state='provisioning'", &[&lease.id,&base]).await?;
        if count != 1 {
            return Err(Error::Conflict("attempt is not provisioning".into()));
        }
        tx.execute(
            "UPDATE fleet_items SET state='executing' WHERE id=$1",
            &[&lease.item],
        )
        .await?;
        event(
            &tx,
            lease.run,
            Some(lease.id),
            "environment.ready",
            json!({"resource":resource,"base":base}),
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }
    /// Caller independently collects durable Hearth storage; worker exit is not a receipt.
    pub async fn submit(
        &self,
        lease: &Attempt,
        proposal: &Proposal,
        receipt: &ArtifactReceipt,
    ) -> Result<()> {
        let head = &proposal.head;
        validate_hash(head)?;
        if proposal.allowed_paths != lease.paths
            || proposal.task != Some(lease.task)
            || proposal.attempt != lease.id
            || proposal.epoch != lease.epoch
            || receipt.attempt != lease.id
            || receipt.epoch != lease.epoch
            || receipt.manifest_sha256 != manifest_digest(proposal)?
            || receipt.bundle_bytes == 0
            || !receipt.bundle_path.starts_with('/')
            || !receipt.receipt_path.starts_with('/')
            || receipt.bundle_sha256.len() != 64
            || !receipt
                .bundle_sha256
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
        {
            return Err(Error::Invalid(
                "artifact receipt does not bind this attempt and proposal".into(),
            ));
        }
        let receipt = serde_json::to_value(receipt)?;
        let mut client = self.pool.get().await?;
        let tx = client.transaction().await?;
        check_lease(&tx, lease).await?;
        let count=tx.execute("UPDATE fleet_attempts SET proposal_head=$2,receipt=$3,state='submitted' WHERE id=$1 AND state='executing' AND base_head=$4", &[&lease.id,&head,&receipt,&proposal.base]).await?;
        if count != 1 {
            return Err(Error::Conflict("attempt is not executing".into()));
        }
        tx.execute(
            "UPDATE fleet_items SET state='submitted' WHERE id=$1",
            &[&lease.item],
        )
        .await?;
        event(
            &tx,
            lease.run,
            Some(lease.id),
            "submitted",
            json!({"head":head,"receipt":receipt}),
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }
    /// Park a received proposal for a person's landing decision. The worker
    /// environment is already destroyed, so the park holds no capacity slot;
    /// the item keeps its paths reserved until someone decides.
    pub async fn await_review(&self, lease: &Attempt) -> Result<()> {
        let mut client = self.pool.get().await?;
        let tx = client.transaction().await?;
        check_lease(&tx, lease).await?;
        let parked = tx
            .execute(
                "UPDATE fleet_attempts SET state='awaiting_review',lease_expires_at=clock_timestamp() WHERE id=$1 AND state='submitted'",
                &[&lease.id],
            )
            .await?;
        if parked != 1 {
            return Err(Error::Conflict(
                "attempt has no submitted proposal to park".into(),
            ));
        }
        tx.execute(
            "UPDATE fleet_items SET state='awaiting_review' WHERE id=$1",
            &[&lease.item],
        )
        .await?;
        event(
            &tx,
            lease.run,
            Some(lease.id),
            "review.requested",
            json!({"epoch":lease.epoch}),
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }
    /// Whether this attempt is parked for a landing decision.
    pub async fn awaiting_review(&self, id: Uuid, epoch: i64) -> Result<bool> {
        let client = self.pool.get().await?;
        let row = client
            .query_one(
                "SELECT state='awaiting_review' FROM fleet_attempts WHERE id=$1 AND epoch=$2",
                &[&id, &epoch],
            )
            .await?;
        Ok(row.get(0))
    }
    /// The stored proposal and receipt of a parked attempt. Both are durable:
    /// the bundle they name lives under the run's artifact root, not in the
    /// worker environment that produced them.
    pub async fn parked_proposal(&self, a: &Attempt) -> Result<(Proposal, ArtifactReceipt)> {
        let client = self.pool.get().await?;
        let Some(row) = client
            .query_opt(
                "SELECT a.proposal_head,a.base_head,a.receipt,i.task_id,i.paths FROM fleet_attempts a JOIN fleet_items i ON i.id=a.item_id WHERE a.id=$1 AND a.epoch=$2 AND a.state='awaiting_review'",
                &[&a.id, &a.epoch],
            )
            .await?
        else {
            return Err(Error::Conflict("attempt is not parked for review".into()));
        };
        let head: String = row.get(0);
        let base: String = row.get(1);
        let receipt: Value = row.get(2);
        let proposal = Proposal {
            task: Some(row.get(3)),
            attempt: a.id,
            epoch: a.epoch,
            base,
            head,
            allowed_paths: row.get(4),
        };
        Ok((proposal, serde_json::from_value(receipt)?))
    }
    /// Decide a parked proposal. Any person with current editor or owner access
    /// to the run's machine may decide; the coordinator and workers cannot,
    /// because they carry no person identity. Approving needs a browser: a CLI
    /// token, which an agent on the person's computer can hold, may only reject
    /// (docs/decisions/decisions-need-a-browser.md).
    pub async fn decide_review(
        &self,
        who: &Principal,
        attempt: Uuid,
        approved: bool,
        reason: Option<&str>,
    ) -> Result<()> {
        if approved {
            who.require_browser("Approving a fleet landing")?;
        }
        let user = person(who)?;
        let reason = reason.map(str::trim).filter(|reason| !reason.is_empty());
        if let Some(reason) = reason
            && reason.chars().count() > 2000
        {
            return Err(Error::Invalid(
                "a review reason must be at most 2000 characters".into(),
            ));
        }
        let mut client = self.pool.get().await?;
        let tx = client.transaction().await?;
        let Some(row) = tx
            .query_opt(
                "SELECT i.run_id,i.id,a.epoch,a.state FROM fleet_attempts a JOIN fleet_items i ON i.id=a.item_id WHERE a.id=$1",
                &[&attempt],
            )
            .await?
        else {
            return Err(Error::NotFound("no such fleet attempt".into()));
        };
        let run: Uuid = row.get(0);
        let item: Uuid = row.get(1);
        let epoch: i64 = row.get(2);
        if row.get::<_, String>(3) != "awaiting_review" {
            return Err(Error::Conflict("attempt is not awaiting review".into()));
        }
        // Authority is the run's team and machine, not whoever started the run:
        // a review is a person's decision on someone else's proposal.
        let owner = tx
            .query_one(
                "SELECT team_id,machine_id FROM fleet_runs WHERE id=$1",
                &[&run],
            )
            .await?;
        authorize(&tx, user, owner.get(0), owner.get(1), true).await?;
        let decision = if approved { "approved" } else { "rejected" };
        let recorded = tx
            .execute(
                "INSERT INTO fleet_reviews(id,attempt_id,epoch,decided_by,decision,reason) VALUES($1,$2,$3,$4,$5,$6) ON CONFLICT (attempt_id,epoch) DO NOTHING",
                &[&Uuid::new_v4(), &attempt, &epoch, &user, &decision, &reason],
            )
            .await?;
        if recorded != 1 {
            return Err(Error::Conflict(
                "this proposal already has a decision".into(),
            ));
        }
        if approved {
            event(
                &tx,
                run,
                Some(attempt),
                "review.approved",
                json!({"epoch":epoch,"by":user}),
            )
            .await?;
        } else {
            tx.execute(
                "UPDATE fleet_attempts SET state='failed',error=$2 WHERE id=$1 AND state='awaiting_review'",
                &[&attempt, &reason],
            )
            .await?;
            tx.execute(
                "UPDATE fleet_items SET state='failed' WHERE id=$1",
                &[&item],
            )
            .await?;
            event(
                &tx,
                run,
                Some(attempt),
                "review.rejected",
                json!({"epoch":epoch,"by":user,"reason":reason}),
            )
            .await?;
        }
        tx.commit().await?;
        Ok(())
    }
    /// Claim an approved park. Its worker environment is already destroyed, so
    /// this reserves no capacity slot; the caller's own execution slots bound it.
    pub async fn claim_reviewed(&self, run: Uuid, lease_secs: i32) -> Result<Option<Attempt>> {
        if !(3..=300).contains(&lease_secs) {
            return Err(Error::Invalid(
                "reviewed work requires a 3..=300 second lease".into(),
            ));
        }
        let mut client = self.pool.get().await?;
        let tx = client.transaction().await?;
        run_scope(&tx, run, None, true).await?;
        let Some(row) = tx
            .query_opt(
                "SELECT a.id,i.id,i.task_id,i.paths,a.epoch,a.holder FROM fleet_attempts a JOIN fleet_items i ON i.id=a.item_id JOIN fleet_reviews v ON v.attempt_id=a.id AND v.epoch=a.epoch AND v.decision='approved' WHERE i.run_id=$1 AND a.state='awaiting_review' AND a.lease_expires_at<=clock_timestamp() ORDER BY v.decided_at LIMIT 1 FOR UPDATE OF a SKIP LOCKED",
                &[&run],
            )
            .await?
        else {
            tx.commit().await?;
            return Ok(None);
        };
        let id: Uuid = row.get(0);
        let item: Uuid = row.get(1);
        let task: i64 = row.get(2);
        let paths: Vec<String> = row.get(3);
        let epoch: i64 = row.get(4);
        // `holder` is immutable for an attempt (0052) and identifies the lease,
        // not the process: a park resumes under the token it was created with,
        // so only the expiry moves.
        let holder: Uuid = row.get(5);
        tx.execute(
            "UPDATE fleet_attempts SET lease_expires_at=clock_timestamp()+make_interval(secs=>$2::integer) WHERE id=$1 AND lease_expires_at<=clock_timestamp()",
            &[&id, &lease_secs],
        )
        .await?;
        event(&tx, run, Some(id), "review.claimed", json!({"epoch":epoch})).await?;
        tx.commit().await?;
        Ok(Some(Attempt {
            id,
            item,
            run,
            task,
            epoch,
            holder,
            paths,
        }))
    }
    pub async fn prepare_integration(&self, lease: &Attempt, expected: &str) -> Result<Uuid> {
        validate_hash(expected)?;
        let mut client = self.pool.get().await?;
        let tx = client.transaction().await?;
        check_lease(&tx, lease).await?;
        let row = tx
            .query_one(
                "SELECT repo,machine_id FROM fleet_runs WHERE id=$1",
                &[&lease.run],
            )
            .await?;
        let repo: String = row.get(0);
        let machine: Uuid = row.get(1);
        let key = format!("{machine}:{repo}");
        tx.query_one(
            "SELECT pg_advisory_xact_lock(hashtextextended($1,0))",
            &[&key],
        )
        .await?;
        let busy:bool=tx.query_one("SELECT EXISTS(SELECT 1 FROM fleet_integrations g JOIN fleet_attempts a ON a.id=g.attempt_id JOIN fleet_items i ON i.id=a.item_id JOIN fleet_runs r ON r.id=i.run_id WHERE r.machine_id=$1 AND r.repo=$2 AND g.state IN ('preparing','verified','uncertain')) OR EXISTS(SELECT 1 FROM heartbox_publications p WHERE p.machine_id=$1 AND p.repository=$2 AND p.state IN ('queued','preparing','verified','reconciling','uncertain'))", &[&machine,&repo]).await?.get(0);
        if busy {
            return Err(Error::Conflict(
                "repository already has an integration in progress".into(),
            ));
        }
        let n = tx
            .execute(
                "UPDATE fleet_attempts SET state='verifying' WHERE id=$1 AND state IN ('submitted','verifying','awaiting_review')",
                &[&lease.id],
            )
            .await?;
        if n != 1 {
            return Err(Error::Conflict("attempt has no submitted proposal".into()));
        }
        let operation = Uuid::new_v4();
        tx.execute("INSERT INTO fleet_integrations(id,attempt_id,operation_id,expected_head,generation) SELECT $2,$1,$2,$3,coalesce(max(generation),0)+1 FROM fleet_integrations WHERE attempt_id=$1", &[&lease.id,&operation,&expected]).await?;
        tx.execute(
            "UPDATE fleet_items SET state='verifying' WHERE id=$1",
            &[&lease.item],
        )
        .await?;
        event(
            &tx,
            lease.run,
            Some(lease.id),
            "integration.intent",
            json!({"operation":operation,"expected":expected}),
        )
        .await?;
        tx.commit().await?;
        Ok(operation)
    }
    pub async fn verified(&self, lease: &Attempt, candidate: &str, evidence: Value) -> Result<()> {
        validate_hash(candidate)?;
        if evidence.get("status").and_then(Value::as_i64) != Some(0) {
            return Err(Error::Invalid(
                "verification must carry successful exit evidence".into(),
            ));
        }
        let mut client = self.pool.get().await?;
        let tx = client.transaction().await?;
        check_lease(&tx, lease).await?;
        let n=tx.execute("UPDATE fleet_integrations SET state='verified',candidate_head=$2,verification=$3 WHERE attempt_id=$1 AND state='preparing'", &[&lease.id,&candidate,&evidence]).await?;
        if n != 1 {
            return Err(Error::Conflict("no integration is preparing".into()));
        }
        event(
            &tx,
            lease.run,
            Some(lease.id),
            "integration.verified",
            json!({"candidate":candidate,"evidence":evidence}),
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }
    /// Call only after independently observing publication of the verified candidate.
    pub async fn published(&self, lease: &Attempt, observed_head: &str) -> Result<()> {
        validate_hash(observed_head)?;
        let mut client = self.pool.get().await?;
        let tx = client.transaction().await?;
        let scope = check_lease(&tx, lease).await?;
        finish_publication(&tx, lease, observed_head, scope).await?;
        tx.commit().await?;
        Ok(())
    }
    pub async fn list_for_thread(&self, who: &Principal, thread: Uuid) -> Result<Vec<Value>> {
        let user = person(who)?;
        let client = self.pool.get().await?;
        let row = client
            .query_opt(
                "SELECT team_id,machine_id FROM threads WHERE id=$1",
                &[&thread],
            )
            .await?
            .ok_or_else(|| Error::NotFound("thread not found".into()))?;
        authorize(&*client, user, row.get(0), row.get(1), false).await?;
        let ids = client
            .query(
                "SELECT id FROM fleet_runs WHERE coordinator=$1 ORDER BY created_at DESC LIMIT 20",
                &[&thread],
            )
            .await?;
        drop(client);
        let mut runs = Vec::new();
        for row in ids {
            runs.push(self.view(who, row.get(0)).await?);
        }
        Ok(runs)
    }
    /// Fence new effects immediately. A cancellation request is not cleanup proof.
    /// Seal a fully accepted fleet, atomically fencing later enqueues.
    pub async fn complete(&self, who: &Principal, run: Uuid) -> Result<()> {
        let mut c = self.pool.get().await?;
        let tx = c.transaction().await?;
        run_scope(&tx, run, Some(who), true).await?;
        let counts=tx.query_one("SELECT count(*),count(*) FILTER(WHERE state<>'integrated') FROM fleet_items WHERE run_id=$1", &[&run]).await?;
        if counts.get::<_, i64>(0) == 0 || counts.get::<_, i64>(1) != 0 {
            return Err(Error::Conflict(
                "only nonempty fully integrated fleets can complete".into(),
            ));
        }
        tx.execute(
            "UPDATE fleet_runs SET state='completed' WHERE id=$1",
            &[&run],
        )
        .await?;
        event(
            &tx,
            run,
            None,
            "completed",
            json!({"accepted":counts.get::<_,i64>(0)}),
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }
    pub async fn cancel(&self, who: &Principal, run: Uuid) -> Result<()> {
        let mut client = self.pool.get().await?;
        let tx = client.transaction().await?;
        run_scope(&tx, run, Some(who), true).await?;
        tx.execute(
            "UPDATE fleet_runs SET state='cancelled' WHERE id=$1",
            &[&run],
        )
        .await?;
        tx.execute("UPDATE fleet_items SET state=CASE WHEN state='queued' THEN 'cancelled' ELSE 'uncertain' END WHERE run_id=$1 AND state IN ('queued','provisioning','executing','submitted','verifying')", &[&run]).await?;
        tx.execute("UPDATE fleet_attempts a SET state='uncertain',error='fleet cancellation requires supervised cleanup' FROM fleet_items i WHERE a.item_id=i.id AND i.run_id=$1 AND a.state IN ('provisioning','executing','submitted','verifying')", &[&run]).await?;
        event(&tx, run, None, "cancel.requested", json!({})).await?;
        tx.commit().await?;
        Ok(())
    }
    /// Observe committed authority for an in-flight effect watchdog. This is
    /// never admission for a new dispatch or a mutation.
    pub async fn observe_current(&self, lease: &Attempt) -> Result<()> {
        let mut c = self.pool.get().await?;
        let tx = c.build_transaction().read_only(true).start().await?;
        // A single committed snapshot checks the same authority as check_lease
        // without contending with mutation admission's run-row lock. This is
        // observation only: dispatch and mutations still call ensure_current.
        let valid: bool = tx
            .query_one(
                "SELECT EXISTS (
                SELECT 1 FROM fleet_runs r
                JOIN fleet_items i ON i.run_id=r.id
                JOIN fleet_attempts a ON a.item_id=i.id
                WHERE r.id=$1 AND r.state='active'
                  AND i.id=$2 AND i.task_id=$3 AND i.paths=$4
                  AND a.id=$5 AND a.epoch=$6 AND a.holder=$7
                  AND i.active_attempt=a.id
                  AND a.lease_expires_at>clock_timestamp()
                  AND a.state IN ('provisioning','executing','submitted','verifying','awaiting_review')
                  AND EXISTS (
                    SELECT 1 FROM team_members t
                    JOIN machine_grants g ON g.user_id=t.user_id
                    JOIN machines m ON m.id=g.machine_id AND m.team_id=t.team_id
                    WHERE t.team_id=r.team_id AND t.user_id=r.started_by
                      AND g.machine_id=r.machine_id AND g.role IN ('editor','owner')
                      AND NOT EXISTS (
                        SELECT 1 FROM machine_accounts q
                        WHERE q.machine_id=r.machine_id AND q.reprovision_required)))",
                &[
                    &lease.run,
                    &lease.item,
                    &lease.task,
                    &lease.paths,
                    &lease.id,
                    &lease.epoch,
                    &lease.holder,
                ],
            )
            .await?
            .get(0);
        tx.commit().await?;
        if !valid {
            return Err(Error::Conflict(
                "fleet attempt no longer has current execution authority".into(),
            ));
        }
        Ok(())
    }
    /// Fence-check each tool dispatch, not only worker creation.
    pub async fn ensure_current(&self, lease: &Attempt) -> Result<()> {
        let mut c = self.pool.get().await?;
        let tx = c.transaction().await?;
        check_lease(&tx, lease).await?;
        tx.commit().await?;
        Ok(())
    }
    /// Invoke after Git reconciliation has proved the prior candidate was not published.
    pub async fn supersede_integration(
        &self,
        lease: &Attempt,
        operation: Uuid,
        observed_target: &str,
    ) -> Result<()> {
        validate_hash(observed_target)?;
        let mut c = self.pool.get().await?;
        let tx = c.transaction().await?;
        check_lease(&tx, lease).await?;
        let n=tx.execute("UPDATE fleet_integrations SET state='superseded' WHERE attempt_id=$1 AND operation_id=$2 AND state IN ('preparing','verified') AND expected_head<>$3 AND candidate_head IS DISTINCT FROM $3", &[&lease.id,&operation,&observed_target]).await?;
        if n != 1 {
            return Err(Error::Conflict(
                "integration cannot be superseded without a moved target".into(),
            ));
        }
        event(
            &tx,
            lease.run,
            Some(lease.id),
            "integration.superseded",
            json!({"operation":operation,"observed":observed_target}),
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }
    pub async fn view(&self, who: &Principal, run: Uuid) -> Result<Value> {
        let mut client = self.pool.get().await?;
        let tx = client.transaction().await?;
        run_scope(&tx, run, Some(who), false).await?;
        let row = tx
            .query_one("SELECT to_jsonb(r) FROM fleet_runs r WHERE id=$1", &[&run])
            .await?;
        let mut value: Value = row.get(0);
        value["items"]=json!(tx.query("SELECT to_jsonb(i)||jsonb_build_object('attempts',(SELECT coalesce(jsonb_agg((to_jsonb(a)||jsonb_build_object('retention',(SELECT to_jsonb(d) FROM fleet_diagnostic_retention d WHERE d.attempt_id=a.id),'environment',(SELECT to_jsonb(e) FROM fleet_environments e WHERE e.attempt_id=a.id),'integration',(SELECT to_jsonb(g) FROM fleet_integrations g WHERE g.attempt_id=a.id ORDER BY g.generation DESC LIMIT 1),'review',(SELECT jsonb_build_object('decision',v.decision,'reason',v.reason,'decided_by',v.decided_by,'decided_at',v.decided_at) FROM fleet_reviews v WHERE v.attempt_id=a.id AND v.epoch=a.epoch))) ORDER BY a.epoch),'[]') FROM fleet_attempts a WHERE a.item_id=i.id)) FROM fleet_items i WHERE run_id=$1 ORDER BY task_id", &[&run]).await?.iter().map(|r|r.get::<_,Value>(0)).collect::<Vec<_>>());
        value["events"] = json!(
            tx.query(
                "SELECT to_jsonb(e) FROM fleet_events e WHERE run_id=$1 ORDER BY id DESC LIMIT 200",
                &[&run]
            )
            .await?
            .iter()
            .map(|r| r.get::<_, Value>(0))
            .collect::<Vec<_>>()
        );
        tx.commit().await?;
        Ok(value)
    }
}
fn person(who: &Principal) -> Result<Uuid> {
    who.user_id()
        .ok_or_else(|| Error::Denied("fleet operations require a person".into()))
}
pub(crate) async fn authorize(
    tx: &impl GenericClient,
    user: Uuid,
    team: Uuid,
    machine: Uuid,
    write: bool,
) -> Result<()> {
    let allowed:bool=tx.query_one("SELECT EXISTS(SELECT 1 FROM team_members t JOIN machine_grants g ON g.user_id=t.user_id JOIN machines m ON m.id=g.machine_id AND m.team_id=t.team_id WHERE t.team_id=$1 AND t.user_id=$2 AND g.machine_id=$3 AND (NOT $4 OR (g.role IN ('editor','owner') AND NOT EXISTS(SELECT 1 FROM machine_accounts a WHERE a.machine_id=$3 AND a.reprovision_required))))", &[&team,&user,&machine,&write]).await?.get(0);
    if !allowed {
        return Err(Error::Denied(
            "fleet requires current machine access".into(),
        ));
    }
    Ok(())
}
pub(super) async fn run_scope(
    tx: &impl GenericClient,
    run: Uuid,
    who: Option<&Principal>,
    write: bool,
) -> Result<Scope> {
    let row = tx
        .query_opt(
            "SELECT team_id,machine_id,started_by,state FROM fleet_runs WHERE id=$1 FOR UPDATE",
            &[&run],
        )
        .await?
        .ok_or_else(|| Error::NotFound("fleet not found".into()))?;
    let scope = Scope {
        team: row.get(0),
        machine: row.get(1),
    };
    let starter: Uuid = row.get(2);
    let user = match who {
        Some(w) => person(w)?,
        None => starter,
    };
    if write && user != starter {
        return Err(Error::Denied(
            "only the initiating person controls this fleet".into(),
        ));
    }
    authorize(tx, user, scope.team, scope.machine, write).await?;
    if write && row.get::<_, String>(3) != "active" {
        return Err(Error::Conflict("fleet is no longer active".into()));
    }
    Ok(scope)
}
pub(super) async fn check_lease(tx: &impl GenericClient, a: &Attempt) -> Result<Scope> {
    let scope = run_scope(tx, a.run, None, true).await?;
    // `awaiting_review` is a leased state here: an approved park is re-leased to
    // the supervisor and then integrated exactly like submitted work. Lease
    // recovery deliberately does not scan it.
    let valid:bool=tx.query_one("SELECT EXISTS(SELECT 1 FROM fleet_attempts a JOIN fleet_items i ON i.id=a.item_id WHERE a.id=$1 AND a.epoch=$2 AND a.holder=$3 AND a.item_id=$4 AND i.run_id=$5 AND i.task_id=$6 AND i.paths=$7 AND i.active_attempt=a.id AND a.lease_expires_at>clock_timestamp() AND a.state IN ('provisioning','executing','submitted','verifying','awaiting_review'))", &[&a.id,&a.epoch,&a.holder,&a.item,&a.run,&a.task,&a.paths]).await?.get(0);
    if !valid {
        return Err(Error::Conflict(
            "fleet attempt lost its lease or epoch".into(),
        ));
    }
    Ok(scope)
}
pub(super) async fn event(
    tx: &impl GenericClient,
    run: Uuid,
    attempt: Option<Uuid>,
    kind: &str,
    detail: Value,
) -> Result<()> {
    tx.execute(
        "INSERT INTO fleet_events(run_id,attempt_id,kind,detail) VALUES($1,$2,$3,$4)",
        &[&run, &attempt, &kind, &detail],
    )
    .await?;
    let row = tx
        .query_one(
            "SELECT team_id,machine_id,started_by FROM fleet_runs WHERE id=$1",
            &[&run],
        )
        .await?;
    let user: Uuid = row.get(2);
    let actor = if matches!(
        kind,
        "created" | "enqueued" | "cancel.requested" | "completed"
    ) {
        Principal::User {
            id: user,
            instance_admin: false,
            via: crate::principal::Via::Internal,
        }
    } else {
        Principal::System
    };
    crate::audit::record(
        tx,
        crate::audit::Event {
            actor: &actor,
            action: &format!("fleet.{kind}"),
            outcome: crate::audit::Outcome::Ok,
            team: Some(row.get(0)),
            machine: Some(row.get(1)),
            host: None,
            detail: json!({"fleet":run,"attempt":attempt,"initiated_by":user,"event":detail}),
        },
    )
    .await?;
    Ok(())
}
pub fn validate_hash(value: &str) -> Result<()> {
    if !matches!(value.len(), 40 | 64)
        || !value
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
    {
        return Err(Error::Invalid(
            "expected full lowercase Git object id".into(),
        ));
    }
    Ok(())
}
pub fn validate_paths(paths: &[String]) -> Result<()> {
    if paths.is_empty() || paths.len() > 100 {
        return Err(Error::Invalid("declare 1..=100 work scopes".into()));
    }
    for p in paths {
        if p != "*"
            && (p.is_empty()
                || p.len() > 4096
                || p.starts_with('/')
                || p.contains('\\')
                || p.split('/')
                    .any(|s| s.is_empty() || s == "." || s == ".." || s == ".git")
                || p.chars().any(char::is_control))
        {
            return Err(Error::Invalid(
                "scope must be a normalized repository-relative path or *".into(),
            ));
        }
    }
    Ok(())
}
pub fn scopes_overlap(left: &[String], right: &[String]) -> bool {
    left.iter().any(|a| {
        right.iter().any(|b| {
            a == "*"
                || b == "*"
                || a == b
                || a.starts_with(&format!("{b}/"))
                || b.starts_with(&format!("{a}/"))
        })
    })
}
fn validate_new(n: &NewFleet) -> Result<()> {
    if n.coordinator.is_nil()
        || !n.repo.starts_with('/')
        || n.repo.len() > 4096
        || n.repo.chars().any(char::is_control)
        || !n.target_ref.starts_with("refs/heads/")
        || n.target_ref.ends_with('/')
        || n.target_ref.contains("..")
        || n.target_ref.contains("@{")
        || n.target_ref
            .chars()
            .any(|c| c.is_control() || " ~^:?*[\\".contains(c))
        || n.verify.is_empty()
        || n.verify.len() > 16
        || n.verify.iter().any(|s| s.is_empty() || s.len() > 16_384)
        || !(1..=4).contains(&n.max_parallel)
        || !(1..=10).contains(&n.max_attempts)
        || !(1..=86400).contains(&n.timeout_secs)
    {
        return Err(Error::Invalid("invalid fleet specification".into()));
    }
    Ok(())
}

fn validate_binding(fingerprint: &str) -> Result<()> {
    if fingerprint.len() != 64
        || !fingerprint
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        return Err(Error::Invalid(
            "installation binding requires a SHA-256 digest".into(),
        ));
    }
    Ok(())
}

pub(super) async fn finish_publication(
    tx: &impl GenericClient,
    lease: &Attempt,
    observed_head: &str,
    scope: Scope,
) -> Result<()> {
    let n=tx.execute("UPDATE fleet_integrations SET state='published',published_at=clock_timestamp() WHERE attempt_id=$1 AND state IN ('verified','uncertain') AND candidate_head=$2", &[&lease.id,&observed_head]).await?;
    if n != 1 {
        return Err(Error::Conflict(
            "observed publication does not match a verified candidate".into(),
        ));
    }
    tx.execute(
        "UPDATE fleet_attempts SET state='integrated' WHERE id=$1",
        &[&lease.id],
    )
    .await?;
    tx.execute(
        "UPDATE fleet_items SET state='integrated' WHERE id=$1",
        &[&lease.item],
    )
    .await?;
    let coordinator: Uuid = tx
        .query_one(
            "SELECT coordinator FROM fleet_runs WHERE id=$1",
            &[&lease.run],
        )
        .await?
        .get(0);
    tasks::close(
        tx,
        scope,
        Actor::Thread(coordinator),
        lease.task,
        "done",
        &format!("Fleet verified and integrated {observed_head}"),
    )
    .await?;
    event(
        tx,
        lease.run,
        Some(lease.id),
        "integrated",
        json!({"head":observed_head}),
    )
    .await?;
    Ok(())
}

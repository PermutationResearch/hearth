//! Lease expiry fences unknown effects and never permits blind replay.
use super::store::{Attempt, FleetStore, check_lease, event};
use crate::db::GenericClient;
use crate::{Error, Result};
use serde::{Deserialize, Serialize};
use serde_json::json;
use uuid::Uuid;
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RecoverableEnvironment {
    pub attempt: Attempt,
    pub backend: String,
    pub ownership_name: String,
    pub resource_id: Option<String>,
    pub job_id: Option<String>,
    pub state: String,
    pub joined: bool,
}
impl FleetStore {
    /// Reconcile SQL only after read-only independent validation of retained evidence.
    pub async fn reconcile_published(&self, a: &Attempt, observed_head: &str) -> Result<()> {
        super::store::validate_hash(observed_head)?;
        let mut c = self.pool.get().await?;
        let tx = c.transaction().await?;
        let scope = super::store::run_scope(&tx, a.run, None, true).await?;
        let repo: String = tx
            .query_one("SELECT repo FROM fleet_runs WHERE id=$1", &[&a.run])
            .await?
            .get(0);
        let key = format!("{}:{repo}", scope.machine);
        tx.query_one(
            "SELECT pg_advisory_xact_lock(hashtextextended($1,0))",
            &[&key],
        )
        .await?;
        let valid=tx.query_opt("SELECT a.id FROM fleet_attempts a JOIN fleet_items i ON i.id=a.item_id JOIN fleet_environments e ON e.attempt_id=a.id WHERE a.id=$1 AND a.epoch=$2 AND a.holder=$3 AND a.item_id=$4 AND i.run_id=$5 AND i.task_id=$6 AND i.paths=$7 AND i.active_attempt=a.id AND a.state='uncertain' AND i.state='uncertain' AND a.receipt IS NOT NULL AND e.joined AND e.state IN ('stopped','destroying','destroyed') FOR UPDATE OF a,i", &[&a.id,&a.epoch,&a.holder,&a.item,&a.run,&a.task,&a.paths]).await?;
        if valid.is_none() {
            return Err(Error::Conflict(
                "only the current uncertain, joined attempt can reconcile publication".into(),
            ));
        }
        super::store::finish_publication(&tx, a, observed_head, scope).await?;
        event(
            &tx,
            a.run,
            Some(a.id),
            "integration.reconciled",
            json!({"head":observed_head,"replayed":false}),
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }

    pub async fn run_timeout(&self, run: Uuid) -> Result<u64> {
        let c = self.pool.get().await?;
        let n: i32 = c
            .query_one("SELECT timeout_secs FROM fleet_runs WHERE id=$1", &[&run])
            .await?
            .get(0);
        Ok(n as u64)
    }
    pub async fn mark_uncertain(&self, a: &Attempt, why: &str) -> Result<()> {
        let mut c = self.pool.get().await?;
        let tx = c.transaction().await?;
        lock_cleanup(&tx, a).await?;
        let why: String = why.chars().take(2000).collect();
        let n=tx.execute("UPDATE fleet_attempts a SET state='uncertain',error=$2 FROM fleet_items i WHERE a.id=$1 AND i.id=a.item_id AND i.active_attempt=a.id AND a.state NOT IN ('integrated','failed','cancelled')", &[&a.id,&why]).await?;
        if n > 0 {
            tx.execute("UPDATE fleet_items SET state='uncertain' WHERE id=$1 AND active_attempt=$2 AND state NOT IN ('integrated','failed','cancelled')", &[&a.item,&a.id]).await?;
            event(
                &tx,
                a.run,
                Some(a.id),
                "attempt.uncertain",
                json!({"reason":why,"replay":false}),
            )
            .await?;
        }
        tx.commit().await?;
        Ok(())
    }
    pub async fn record_create_job(&self, a: &Attempt, job: &str) -> Result<()> {
        if job.is_empty() || job.len() > 200 {
            return Err(Error::Invalid("invalid create job identity".into()));
        }
        let mut c = self.pool.get().await?;
        let tx = c.transaction().await?;
        check_lease(&tx, a).await?;
        let n=tx.execute("UPDATE fleet_environments SET job_id=$2,updated_at=clock_timestamp() WHERE attempt_id=$1 AND state='creating' AND (job_id IS NULL OR job_id=$2)", &[&a.id,&job]).await?;
        if n != 1 {
            return Err(Error::Conflict(
                "environment cannot accept this create job".into(),
            ));
        }
        event(
            &tx,
            a.run,
            Some(a.id),
            "environment.job",
            json!({"job":job}),
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }
    pub async fn runnable_runs(&self) -> Result<Vec<Uuid>> {
        let c = self.pool.get().await?;
        Ok(c.query("SELECT id FROM fleet_runs r WHERE state='active' AND EXISTS(SELECT 1 FROM fleet_items i WHERE i.run_id=r.id AND i.state='queued') ORDER BY created_at LIMIT 100", &[]).await?.iter().map(|r|r.get(0)).collect())
    }
    pub async fn sweep_expired(&self) -> Result<usize> {
        let mut c = self.pool.get().await?;
        let tx = c.transaction().await?;
        // All mutation paths lock run -> item/attempt -> environment in that order.
        let runs=tx.query("SELECT r.id FROM fleet_runs r WHERE EXISTS(SELECT 1 FROM fleet_items i JOIN fleet_attempts a ON a.id=i.active_attempt WHERE i.run_id=r.id AND a.state IN ('provisioning','executing','submitted','verifying') AND a.lease_expires_at<=clock_timestamp()) ORDER BY r.id FOR UPDATE OF r SKIP LOCKED", &[]).await?;
        let mut count = 0;
        for r in runs {
            let run: Uuid = r.get(0);
            let rows=tx.query("SELECT a.id,i.id FROM fleet_attempts a JOIN fleet_items i ON i.active_attempt=a.id WHERE i.run_id=$1 AND a.state IN ('provisioning','executing','submitted','verifying') AND a.lease_expires_at<=clock_timestamp() ORDER BY a.id FOR UPDATE OF a,i SKIP LOCKED", &[&run]).await?;
            for row in rows {
                let id: Uuid = row.get(0);
                let item: Uuid = row.get(1);
                tx.execute("UPDATE fleet_attempts SET state='uncertain',error='lease expired; reconcile execution before replacement' WHERE id=$1", &[&id]).await?;
                tx.execute(
                    "UPDATE fleet_items SET state='uncertain' WHERE id=$1",
                    &[&item],
                )
                .await?;
                tx.execute("UPDATE fleet_environments SET state='uncertain',updated_at=clock_timestamp() WHERE attempt_id=$1 AND state NOT IN ('stopped','destroying','destroyed')", &[&id]).await?;
                event(&tx, run, Some(id), "lease.expired", json!({"replay":false})).await?;
                count += 1;
            }
        }
        tx.commit().await?;
        Ok(count)
    }
    pub async fn recoverable_environments(&self) -> Result<Vec<RecoverableEnvironment>> {
        let c = self.pool.get().await?;
        Ok(c.query("SELECT a.id,a.item_id,i.run_id,i.task_id,a.epoch,a.holder,i.paths,e.backend,e.ownership_name,e.resource_id,e.job_id,e.state,e.joined FROM fleet_environments e JOIN fleet_attempts a ON a.id=e.attempt_id JOIN fleet_items i ON i.id=a.item_id WHERE a.state IN ('uncertain','cancelled','failed','integrated') AND (e.state<>'destroyed' OR (a.state='uncertain' AND EXISTS(SELECT 1 FROM fleet_integrations g WHERE g.attempt_id=a.id AND g.state IN ('verified','uncertain') AND g.candidate_head IS NOT NULL))) AND NOT (e.state='stopped' AND e.joined AND a.receipt IS NULL AND NOT EXISTS(SELECT 1 FROM fleet_diagnostic_retention d WHERE d.attempt_id=a.id AND d.epoch=a.epoch AND d.resource_id=e.resource_id AND d.delete_after<=clock_timestamp())) ORDER BY e.updated_at LIMIT 100", &[]).await?.iter().map(|r|RecoverableEnvironment{
   attempt:Attempt{id:r.get(0),item:r.get(1),run:r.get(2),task:r.get(3),epoch:r.get(4),holder:r.get(5),paths:r.get(6)},backend:r.get(7),ownership_name:r.get(8),resource_id:r.get(9),job_id:r.get(10),state:r.get(11),joined:r.get(12)
  }).collect())
    }
    /// Fixed lifecycle observation; grants need not survive to stop revoked work.
    pub async fn observe_stopped(&self, a: &Attempt, resource: &str) -> Result<()> {
        let mut c = self.pool.get().await?;
        let tx = c.transaction().await?;
        lock_cleanup(&tx, a).await?;
        let n=tx.execute("UPDATE fleet_environments e SET resource_id=$2,state='stopped',joined=true,updated_at=clock_timestamp() FROM fleet_attempts a WHERE e.attempt_id=$1 AND a.id=e.attempt_id AND a.epoch=$3 AND e.state<>'destroyed' AND (e.resource_id IS NULL OR e.resource_id=$2)", &[&a.id,&resource,&a.epoch]).await?;
        if n != 1 {
            return Err(Error::Conflict(
                "stop observation does not match worker identity".into(),
            ));
        }
        event(
            &tx,
            a.run,
            Some(a.id),
            "environment.stopped",
            json!({"resource":resource}),
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }
    pub async fn begin_destroy(&self, a: &Attempt) -> Result<()> {
        let mut c = self.pool.get().await?;
        let tx = c.transaction().await?;
        lock_cleanup(&tx, a).await?;
        let n=tx.execute("UPDATE fleet_environments SET state='destroying',updated_at=clock_timestamp() WHERE attempt_id=$1 AND state='stopped' AND joined", &[&a.id]).await?;
        if n != 1 {
            return Err(Error::Conflict(
                "only joined stopped environments can be destroyed".into(),
            ));
        }
        event(
            &tx,
            a.run,
            Some(a.id),
            "environment.destroy.intent",
            json!({}),
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }
    pub async fn observe_destroyed(&self, a: &Attempt) -> Result<()> {
        let mut c = self.pool.get().await?;
        let tx = c.transaction().await?;
        lock_cleanup(&tx, a).await?;
        let n=tx.execute("UPDATE fleet_environments SET state='destroyed',updated_at=clock_timestamp() WHERE attempt_id=$1 AND state='destroying' AND joined", &[&a.id]).await?;
        if n != 1 {
            return Err(Error::Conflict("no deletion intent to reconcile".into()));
        }
        event(&tx, a.run, Some(a.id), "environment.destroyed", json!({})).await?;
        tx.commit().await?;
        Ok(())
    }
}

async fn lock_cleanup(tx: &impl GenericClient, a: &Attempt) -> Result<()> {
    if tx.query_opt("SELECT r.id FROM fleet_runs r JOIN fleet_items i ON i.run_id=r.id JOIN fleet_attempts b ON b.item_id=i.id WHERE r.id=$1 AND i.id=$2 AND b.id=$3 AND b.epoch=$4 AND b.holder=$5 AND i.task_id=$6 FOR UPDATE OF r", &[&a.run,&a.item,&a.id,&a.epoch,&a.holder,&a.task]).await?.is_none(){return Err(Error::Conflict("cleanup ownership does not match the attempt".into()));}
    Ok(())
}

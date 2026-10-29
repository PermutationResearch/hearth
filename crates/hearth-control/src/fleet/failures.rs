//! Settle only known failures; an effect intent always retains uncertain ownership.
use super::integration::{RejectedCandidate, manifest_digest};
use super::store::{Attempt, FleetStore, check_lease, event};
use crate::db::GenericClient;
use crate::{Error, Result};
use serde_json::json;
use uuid::Uuid;

impl FleetStore {
    /// The driver calls this only before reserving any disposable environment.
    /// A missing create reply is never a preflight failure, even without a box ID.
    pub async fn fail_preflight(&self, a: &Attempt, reason: &str) -> Result<()> {
        let mut client = self.pool.get().await?;
        let tx = client.transaction().await?;
        check_lease(&tx, a).await?;
        let safe = tx.query_opt(
            "SELECT a.id FROM fleet_attempts a JOIN fleet_items i ON i.id=a.item_id
             WHERE a.id=$1 AND i.active_attempt=a.id AND a.state='provisioning'
             AND i.state='provisioning' AND a.worker_thread IS NULL
             AND a.base_head IS NULL AND a.proposal_head IS NULL AND a.receipt IS NULL
             AND NOT EXISTS(SELECT 1 FROM fleet_environments WHERE attempt_id=a.id)
             AND NOT EXISTS(SELECT 1 FROM threads WHERE id=a.id)
             AND NOT EXISTS(SELECT 1 FROM fleet_events WHERE attempt_id=a.id AND kind IN ('environment.binding','environment.intent'))
             FOR UPDATE OF a,i", &[&a.id],
        ).await?;
        if safe.is_none() {
            return Err(Error::Conflict(
                "attempt has crossed the preflight effect boundary".into(),
            ));
        }
        let reason: String = reason.chars().take(2000).collect();
        tx.execute(
            "UPDATE fleet_attempts SET state='failed',error=$2 WHERE id=$1",
            &[&a.id, &reason],
        )
        .await?;
        tx.execute(
            "UPDATE fleet_items SET state='failed' WHERE id=$1",
            &[&a.item],
        )
        .await?;
        event(
            &tx,
            a.run,
            Some(a.id),
            "attempt.preflight_failed",
            json!({"reason":reason,"replay":false}),
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }

    /// Rejection is sealed by the fixed verifier, after durable collection and
    /// an independent backend stop observation. Task completion is unchanged.
    pub async fn fail_verification(
        &self,
        a: &Attempt,
        operation: Uuid,
        rejected: &RejectedCandidate,
    ) -> Result<()> {
        let candidate = rejected.candidate();
        let proposal = candidate.proposal();
        if proposal.attempt != a.id
            || proposal.epoch != a.epoch
            || proposal.task != Some(a.task)
            || proposal.allowed_paths != a.paths
        {
            return Err(Error::Conflict(
                "verification rejection belongs to another attempt".into(),
            ));
        }
        let manifest = manifest_digest(proposal)?;
        let mut client = self.pool.get().await?;
        let tx = client.transaction().await?;
        check_lease(&tx, a).await?;
        let valid = tx
            .query_opt(
                "SELECT a.id FROM fleet_attempts a JOIN fleet_items i ON i.id=a.item_id
             JOIN fleet_environments e ON e.attempt_id=a.id
             WHERE a.id=$1 AND i.active_attempt=a.id AND a.state='verifying' AND i.state='verifying'
             AND a.base_head=$2 AND a.proposal_head=$3 AND a.receipt->>'manifest_sha256'=$4
             AND e.joined AND e.state IN ('stopped','destroying','destroyed')
             FOR UPDATE OF a,i,e",
                &[&a.id, &proposal.base, &proposal.head, &manifest],
            )
            .await?;
        if valid.is_none() {
            return Err(Error::Conflict(
                "verification rejection requires the current durable proposal and joined worker"
                    .into(),
            ));
        }
        let evidence = json!({"status":52,"candidate":candidate,"verification_sha256":rejected.verification_sha256(),"log_path":rejected.log_path(),"replay":false});
        let n = tx.execute(
            "UPDATE fleet_integrations SET state='failed',candidate_head=$4,verification=$5
             WHERE id=$1 AND operation_id=$1 AND attempt_id=$2 AND state='preparing' AND expected_head=$3",
            &[&operation,&a.id,&candidate.parent(),&candidate.commit(),&evidence],
        ).await?;
        if n != 1 {
            return Err(Error::Conflict(
                "verification rejection does not match the preparing integration".into(),
            ));
        }
        let reason = "candidate verification check failed; inspect retained verification evidence";
        tx.execute(
            "UPDATE fleet_attempts SET state='failed',error=$2 WHERE id=$1",
            &[&a.id, &reason],
        )
        .await?;
        tx.execute(
            "UPDATE fleet_items SET state='failed' WHERE id=$1",
            &[&a.item],
        )
        .await?;
        event(
            &tx,
            a.run,
            Some(a.id),
            "integration.rejected",
            json!({"operation":operation,"evidence":evidence}),
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }
}

//! Observe retained evidence after a crash; never repeat a Git publication.
use super::integration::{
    ArtifactReceipt, IntegrationTarget, Integrator, Proposal, PublicationState,
};
use super::runtime::FleetRuntime;
use super::store::Attempt;
use crate::db::GenericClient;
use crate::threads::{HomeIntegrationExecutor, Threads};
use crate::{Error, Result};
use serde_json::Value;
use uuid::Uuid;
impl FleetRuntime {
    pub(crate) async fn reconcile_publication(
        &self,
        threads: &Threads,
        a: &Attempt,
    ) -> Result<bool> {
        let c = self.pool.get().await?;
        let row=c.query_opt("SELECT r.coordinator,r.started_by,r.machine_id,r.repo,r.target_ref,a.base_head,a.proposal_head,a.receipt,g.verification,g.expected_head,g.candidate_head,u.unix_name FROM fleet_attempts a JOIN fleet_items i ON i.id=a.item_id JOIN fleet_runs r ON r.id=i.run_id JOIN users u ON u.id=r.started_by JOIN LATERAL (SELECT * FROM fleet_integrations WHERE attempt_id=a.id ORDER BY generation DESC LIMIT 1) g ON true WHERE a.id=$1 AND a.epoch=$2 AND a.holder=$3 AND i.id=$4 AND i.run_id=$5 AND i.active_attempt=a.id AND a.state='uncertain' AND r.state='active' AND g.state IN ('verified','uncertain') AND g.candidate_head IS NOT NULL",&[&a.id,&a.epoch,&a.holder,&a.item,&a.run]).await?;
        let Some(row) = row else { return Ok(false) };
        let coordinator: Uuid = row.get(0);
        let user: Uuid = row.get(1);
        let machine: Uuid = row.get(2);
        let repo: String = row.get(3);
        let target_ref: String = row.get(4);
        let receipt = recorded_receipt(row.get::<_, Value>(7))?;
        let evidence: Value = row.get(8);
        let expected: String = row.get(9);
        let candidate: String = row.get(10);
        let login: Option<String> = row.get(11);
        let login = login.ok_or_else(|| {
            Error::Conflict("publication recovery requires the admitted person identity".into())
        })?;
        let proposal = Proposal {
            task: Some(a.task),
            attempt: a.id,
            epoch: a.epoch,
            base: row.get(5),
            head: row.get(6),
            allowed_paths: a.paths.clone(),
        };
        drop(c);
        let project = self.project(machine, &repo)?;
        self.store
            .ensure_environment_binding(a, &self.environment_binding(project))
            .await?;
        if evidence
            .pointer("/candidate/parent")
            .and_then(Value::as_str)
            != Some(expected.as_str())
            || evidence
                .pointer("/candidate/commit")
                .and_then(Value::as_str)
                != Some(candidate.as_str())
        {
            return Err(Error::Conflict(
                "retained integration and verification identities disagree".into(),
            ));
        }
        let integrator = Integrator::new(
            HomeIntegrationExecutor::new(threads.clone(), coordinator),
            IntegrationTarget {
                repository: repo,
                target_ref,
                artifact_root: project.artifact_root.clone(),
                author_name: login,
                author_email: format!("{}@hearth.invalid", user.simple()),
            },
        )?;
        let observed = integrator
            .observe_recorded(&proposal, &receipt, &evidence)
            .await?;
        if observed.state != PublicationState::AlreadyPublished
            || observed.observed_target != candidate
        {
            return Err(Error::Conflict("retained candidate is not the exact verified canonical head; publication remains uncertain and is not replayed".into()));
        }
        self.store
            .reconcile_published(a, &observed.observed_target)
            .await?;
        Ok(true)
    }
}
fn recorded_receipt(value: Value) -> Result<ArtifactReceipt> {
    let invalid = || Error::Conflict("retained artifact receipt is incomplete".into());
    let text = |key: &str| value[key].as_str().map(str::to_owned).ok_or_else(invalid);
    Ok(ArtifactReceipt {
        attempt: Uuid::parse_str(&text("attempt")?).map_err(|_| invalid())?,
        epoch: value["epoch"].as_i64().ok_or_else(invalid)?,
        manifest_sha256: text("manifest_sha256")?,
        bundle_sha256: text("bundle_sha256")?,
        bundle_bytes: value["bundle_bytes"].as_u64().ok_or_else(invalid)?,
        bundle_path: text("bundle_path")?,
        receipt_path: text("receipt_path")?,
    })
}

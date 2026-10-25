//! Unknown creation or missing artifacts retain visible ownership, never replay.
use super::{agentbox::Ownership, recovery::RecoverableEnvironment, runtime::FleetRuntime};
use crate::{
    Error, Result,
    db::GenericClient,
    threads::{HomeIntegrationExecutor, Threads},
};
impl FleetRuntime {
    pub async fn reconcile_environment(
        &self,
        threads: &Threads,
        env: &RecoverableEnvironment,
    ) -> Result<()> {
        if env.backend != "agentbox" {
            return Err(Error::Conflict(
                "no qualified cleanup driver for this backend".into(),
            ));
        }
        let mut c = self.pool.get().await?;
        let guard = c.transaction().await?;
        let key = format!("hearth.fleet.cleanup.{}", env.attempt.id);
        let held: bool = guard
            .query_one(
                "SELECT pg_try_advisory_xact_lock(hashtextextended($1,0))",
                &[&key],
            )
            .await?
            .get(0);
        if !held {
            return Ok(());
        }
        let row = guard
            .query_one(
                "SELECT machine_id,repo,(SELECT receipt IS NOT NULL FROM fleet_attempts WHERE id=$2),coordinator FROM fleet_runs WHERE id=$1",
                &[&env.attempt.run,&env.attempt.id],
            )
            .await?;
        let has_receipt: bool = row.get(2);
        let retained = self.store.due_retention(&env.attempt).await?;
        if env.state == "stopped" && env.joined && !has_receipt && retained.is_none() {
            guard.commit().await?;
            return Ok(());
        }
        let machine = row.get(0);
        let repo: String = row.get(1);
        let project = self.project(machine, &repo)?;
        self.store
            .ensure_environment_binding(&env.attempt, &self.environment_binding(project))
            .await?;
        if env.state == "destroyed" {
            self.reconcile_publication(threads, &env.attempt).await?;
            guard.commit().await?;
            return Ok(());
        }
        match threads.stop_fleet_worker(env.attempt.id).await {
            Ok(()) | Err(Error::NotFound(_)) => {}
            Err(error) => return Err(error),
        }
        let owner = Ownership {
            attempt: env.attempt.id,
            epoch: env.attempt.epoch,
        };
        let named = self.client.reconcile(&project.project_id, owner).await?;
        if let (Some(expected), Some(found)) = (&env.resource_id, &named) {
            if expected != &found.id {
                return Err(Error::Conflict(
                    "cleanup name and persisted identity disagree".into(),
                ));
            }
        }
        let resource = match env.resource_id.clone().or_else(|| named.map(|r| r.id)) {
            Some(id) => id,
            None => {
                if let Some(job) = &env.job_id {
                    let job = self.client.job(job).await?;
                    match job.box_id {
                        Some(id) => id,
                        None => {
                            return Err(Error::Conflict(format!(
                                "provisioning outcome is {}; retain intent before replacement",
                                job.status
                            )));
                        }
                    }
                } else {
                    return Err(Error::Conflict("creation reply lost; locate the named provider resource before replacement".into()));
                }
            }
        };
        let live = self
            .client
            .inspect_owned_live(&project.project_id, owner, &resource)
            .await?;
        let Some(live) = live else {
            if env.state == "destroying" && env.joined {
                self.store.observe_destroyed(&env.attempt).await?;
                self.reconcile_publication(threads, &env.attempt).await?;
                guard.commit().await?;
                return Ok(());
            }
            return Err(Error::Conflict("worker absent without completed deletion intent; retain uncertain attempt and evidence".into()));
        };
        if live.status != "stopped" {
            if !matches!(live.status.as_str(), "running" | "paused") {
                return Err(Error::Conflict(
                    "backend state is not qualified for cleanup".into(),
                ));
            }
            // Later attempts always probe first; mutations never retry on lost replies.
            self.client
                .stop_owned(&project.project_id, owner, &resource)
                .await?;
            let stopped = self
                .client
                .inspect_owned_live(&project.project_id, owner, &resource)
                .await?;
            if !stopped.is_some_and(|r| r.status == "stopped") {
                return Err(Error::Conflict(
                    "backend has not proved worker stopped".into(),
                ));
            }
        }
        self.store.observe_stopped(&env.attempt, &resource).await?;
        // PostgreSQL gates deletion on joined execution and durable artifact receipt.
        if !has_receipt {
            let Some(retained) = retained else {
                guard.commit().await?;
                return Ok(());
            };
            let executor = HomeIntegrationExecutor::new(threads.clone(), row.get(3));
            let receipt = super::diagnostics::persist_diagnostics(
                &executor,
                &project.artifact_root,
                &retained,
            )
            .await?;
            self.store
                .record_retention_receipt(&env.attempt, &receipt)
                .await?;
        }
        self.store.begin_destroy(&env.attempt).await?;
        self.client
            .destroy_owned(&project.project_id, owner, &resource)
            .await?;
        if self
            .client
            .inspect_owned_live(&project.project_id, owner, &resource)
            .await?
            .is_some()
        {
            return Err(Error::Conflict("provider deletion remains pending".into()));
        }
        self.store.observe_destroyed(&env.attempt).await?;
        self.reconcile_publication(threads, &env.attempt).await?;
        guard.commit().await?;
        Ok(())
    }
}

//! Trial clones (docs/plans/machine-aware-tools.md, slice 2): a copy of a
//! machine, which may be running, made for one `try_in_clone` call. A trial
//! is reserved like any clone, so it counts toward the team's quota and is
//! billed like any machine, and it records its source and its call
//! (`machines.trial_of`, `trial_call`). Deleting a source removes its trials
//! first.

use super::*;

/// The `trial_call` a thread's call is recorded under.
pub fn trial_call(thread: Uuid, call: &str) -> Result<String> {
    let key = format!("{thread}:{call}");
    if call.is_empty() || key.len() > 200 {
        return Err(Error::Invalid(
            "a trial's call id must be 1 to 160 characters".into(),
        ));
    }
    Ok(key)
}

impl<R: HostRpc> Control<R> {
    /// Copy `source` for the call `call` of thread `thread`, as `who`, who
    /// needs the clone right on it. The copy lands on the source's host, is
    /// stopped, and is named `trial-<8 hex>`.
    pub async fn start_trial(
        &self,
        who: &Principal,
        team_slug: &str,
        source: &str,
        thread: Uuid,
        call: &str,
    ) -> Result<Machine> {
        let key = trial_call(thread, call)?;
        let (src, _, src_target) = self
            .machine_for(who, team_slug, source, Action::Clone)
            .await?;
        if src.image.starts_with(super::CI_IMAGE_PREFIX) {
            return Err(Error::Denied(format!(
                "{source} is a CI machine, and only the runner clones those"
            )));
        }
        if src.trial_of.is_some() {
            return Err(Error::Conflict(format!(
                "machine {source} is itself a trial copy; trials are made of ordinary machines"
            )));
        }
        let team = self.visible_team(who, team_slug).await?;
        let id = Uuid::new_v4();
        let mut client = self.creation_client(id).await?;
        let name = format!("trial-{}", &id.simple().to_string()[..8]);
        let host_name = host_machine_name(id);
        let spec = NewMachine {
            name: name.clone(),
            image: src.image.clone(),
            vcpus: u8::try_from(src.vcpus).unwrap_or(1),
            mem_mib: u32::try_from(src.mem_mib).unwrap_or(128),
            disk_gib: src.disk_gib.and_then(|d| u32::try_from(d).ok()),
            region: None,
        };
        let host = self
            .place_and_reserve(
                &mut client,
                who,
                id,
                &team,
                &name,
                &host_name,
                &spec,
                Some(&src),
                None,
            )
            .await?;
        // Recorded before the host is asked, so a lost reply or a restart
        // still finds the trial by its call.
        client
            .execute(
                "UPDATE machines SET trial_of = $2, trial_call = $3 WHERE id = $1",
                &[&id, &src.id, &key],
            )
            .await?;
        let target = Target {
            machine: Some(id),
            ..src_target
        };
        let request = json!({
            "op": "trial_clone",
            "source": src.host_machine_name,
            "target": host_name,
            "cert_access": self.cert_access(),
        });
        let detail = json!({"source": source, "name": name, "trial_call": key});
        match self.rpc.call(&host, &request).await {
            Ok(view) => {
                let tx = client.transaction().await?;
                let machine = self
                    .finish_in(&tx, who, Action::Clone, target, id, &view, detail)
                    .await?;
                tx.commit().await?;
                Ok(machine)
            }
            Err(err) => {
                let report = self
                    .rpc
                    .call(&host, &json!({"op": "show", "name": host_name}))
                    .await;
                let mut detail = detail;
                detail["error"] = json!(err.message());
                detail["reconciliation_required"] = json!(true);
                self.record_uncertain_machine(
                    &mut client,
                    who,
                    Action::Clone,
                    target,
                    report,
                    detail,
                )
                .await?;
                Err(err)
            }
        }
    }

    /// The trial a thread's call made, by name, if it still exists.
    pub async fn trial_of_call(&self, thread: Uuid, call: &str) -> Result<Option<String>> {
        let key = trial_call(thread, call)?;
        let client = self.pool.get().await?;
        Ok(client
            .query_opt("SELECT name FROM machines WHERE trial_call = $1", &[&key])
            .await?
            .map(|row| row.get(0)))
    }

    /// Stop and delete the trial `name`, as `who`. Refuses a machine that is
    /// not a trial, so a mistaken name never deletes real work.
    pub async fn end_trial(&self, who: &Principal, team_slug: &str, name: &str) -> Result<()> {
        let (machine, host, target) = self
            .machine_for(who, team_slug, name, Action::Delete)
            .await?;
        let Some(source) = machine.trial_of else {
            return Err(Error::Conflict(format!(
                "machine {name} is not a trial copy"
            )));
        };
        self.remove_trial(
            who,
            &machine,
            &host,
            target,
            json!({"name": name, "trial_of": source}),
        )
        .await
    }

    /// Remove every trial of `source` before it is deleted: a trial's disk is
    /// a clone of the source's, so deleting the source first would promote
    /// the trial in its place.
    pub(super) async fn remove_trials_of(&self, who: &Principal, source: &Machine) -> Result<()> {
        let client = self.pool.get().await?;
        let trials: Vec<Machine> = client
            .query(
                &format!("SELECT {MACHINE_COLUMNS} FROM machines WHERE trial_of = $1"),
                &[&source.id],
            )
            .await?
            .iter()
            .map(Machine::from_row)
            .collect();
        drop(client);
        for trial in trials {
            let client = self.pool.get().await?;
            let host = registry::host_by_id(&*client, trial.host_id)
                .await?
                .ok_or_else(|| Error::Internal(format!("trial {} has no host", trial.name)))?;
            drop(client);
            let target = Target {
                team: Some(trial.team_id),
                machine: Some(trial.id),
                ..Target::default()
            };
            let detail = json!({"name": trial.name, "trial_of": source.id, "because": "its source is being deleted"});
            self.remove_trial(who, &trial, &host, target, detail)
                .await?;
        }
        Ok(())
    }

    /// Stop the trial on its host (a stopped one reports so), then delete it
    /// there and here.
    async fn remove_trial(
        &self,
        who: &Principal,
        trial: &Machine,
        host: &Host,
        target: Target,
        detail: Value,
    ) -> Result<()> {
        self.rpc
            .call(
                host,
                &json!({"op": "stop", "name": trial.host_machine_name}),
            )
            .await?;
        self.delete_admitted_machine(who, trial, host, target, detail)
            .await
    }
}

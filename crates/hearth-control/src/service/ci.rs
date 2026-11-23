//! CI machines: created, booted and destroyed for the GitHub Actions runner
//! (docs/plans/github-actions-runner.md). They are ordinary machines, on the same
//! authorization and audit path, in the team the operator names.

use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use uuid::Uuid;

use super::{Control, NewMachine};
use crate::db::GenericClient;
use crate::hostrpc::HostRpc;
use crate::principal::Principal;
use crate::{Error, Result};

/// The vsock port of `hearth-ci-register` in the guest image.
pub const REGISTER_PORT: u16 = 7701;
/// How long a booting guest has to start listening.
const REGISTER_TRIES: u32 = 120;
/// One attempt: a guest that accepts and stays silent must not hold up the loop.
const REGISTER_ATTEMPT: std::time::Duration = std::time::Duration::from_secs(10);

impl<R: HostRpc> Control<R> {
    /// Creates a stopped machine. `false` means no host or quota has room now,
    /// which is not an error: the job waits at GitHub.
    pub async fn ci_reserve(
        &self,
        runs_as: Uuid,
        team: &str,
        request: &NewMachine,
        seed: Option<&str>,
    ) -> Result<bool> {
        if !request.image.starts_with(super::CI_IMAGE_PREFIX) {
            return Err(Error::Invalid(format!(
                "CI machines use an image starting {:?}, so they get the CI egress class; {} does not",
                super::CI_IMAGE_PREFIX,
                request.image
            )));
        }
        let who = ci_principal(runs_as);
        let cloned = match seed {
            Some(seed) => self
                .clone_admitted(&who, team, seed, &request.name)
                .await
                .map(|_| ()),
            None => Err(Error::NotFound("no seed".into())),
        };
        // A cache is only an optimization: if the seed's host is full or gone, a job
        // still gets a machine, from the image.
        let made = match cloned {
            Ok(()) => Ok(()),
            Err(_) => self
                .create_machine_from(&who, team, request, None, None)
                .await
                .map(|_| ()),
        };
        match made {
            Ok(()) => Ok(true),
            Err(Error::Conflict(_)) => Ok(false),
            Err(error) => Err(error),
        }
    }

    /// Stops a CI machine and keeps its disk for later machines to clone.
    pub async fn ci_keep(&self, runs_as: Uuid, team: &str, name: &str) -> Result<()> {
        let who = ci_principal(runs_as);
        let machine = self.show_machine(&who, team, name).await?;
        if machine.state == "stopped" {
            return Ok(());
        }
        self.stop_machine(&who, team, name).await.map(|_| ())
    }

    /// Boots a CI machine, holds it against the idle sweep, and hands the runner
    /// its registration over vsock. Nothing here logs or stores the registration.
    pub async fn ci_boot(
        &self,
        runs_as: Uuid,
        team: &str,
        name: &str,
        repository_id: i64,
        registration: &str,
    ) -> Result<()> {
        let who = ci_principal(runs_as);
        let machine = self.start_machine(&who, team, name).await?;
        {
            let client = self.pool.get().await?;
            client
                .execute(
                    "INSERT INTO machine_activity_leases (id, machine_id, holder, expires_at)
                     VALUES ($1, $2, 'ci', 'infinity'::timestamptz)",
                    &[&Uuid::new_v4(), &machine.id],
                )
                .await?;
        }
        let host = {
            let client = self.pool.get().await?;
            crate::registry::host_by_id(&*client, machine.host_id)
                .await?
                .ok_or_else(|| Error::NotFound(format!("the host of machine {name}")))?
        };
        let message = format!("{repository_id}\n{registration}\n");
        let mut last = None;
        for _ in 0..REGISTER_TRIES {
            match self
                .ci_register_once(&host, &machine.host_machine_name, &message)
                .await
            {
                Ok(()) => return Ok(()),
                Err(error @ Error::Conflict(_)) => return Err(error),
                Err(error) => last = Some(error),
            }
            tokio::time::sleep(std::time::Duration::from_secs(1)).await;
        }
        Err(last.unwrap_or_else(|| Error::Host("the guest never listened".into())))
    }

    async fn ci_register_once(
        &self,
        host: &crate::registry::Host,
        machine: &str,
        message: &str,
    ) -> Result<()> {
        tokio::time::timeout(
            REGISTER_ATTEMPT,
            self.ci_register_attempt(host, machine, message),
        )
        .await
        .map_err(|_| Error::Host("the guest did not answer its registration".into()))?
    }

    async fn ci_register_attempt(
        &self,
        host: &crate::registry::Host,
        machine: &str,
        message: &str,
    ) -> Result<()> {
        let stream = self.rpc.connect(host, machine, REGISTER_PORT).await?;
        let (read, mut write) = tokio::io::split(stream);
        let host_error = |e: std::io::Error| Error::Host(format!("guest registration: {e}"));
        write
            .write_all(message.as_bytes())
            .await
            .map_err(host_error)?;
        write.flush().await.map_err(host_error)?;
        let mut answer = String::new();
        BufReader::new(read.take(256))
            .read_line(&mut answer)
            .await
            .map_err(host_error)?;
        match answer.trim() {
            "ok" => Ok(()),
            "" => Err(Error::Host("the guest is not listening yet".into())),
            // The guest said no. It will say no again.
            refused => Err(Error::Conflict(format!(
                "the guest refused the registration: {refused}"
            ))),
        }
    }

    /// Ends a CI machine's job.
    pub async fn ci_stop(&self, runs_as: Uuid, team: &str, name: &str) -> Result<()> {
        self.stop_machine(&ci_principal(runs_as), team, name)
            .await
            .map(|_| ())
    }

    /// Removes a CI machine and its disk. One already gone is fine.
    pub async fn ci_destroy(&self, runs_as: Uuid, team: &str, name: &str) -> Result<()> {
        match self
            .delete_machine(&ci_principal(runs_as), team, name)
            .await
        {
            Err(Error::NotFound(_) | Error::Denied(_)) => {
                let still_there = self
                    .list_machines(&ci_principal(runs_as), team)
                    .await?
                    .iter()
                    .any(|m| m.name == name);
                if still_there {
                    return Err(Error::Denied(format!(
                        "the CI identity may not remove machine {name}"
                    )));
                }
                Ok(())
            }
            other => other,
        }
    }

    /// CI machines of a scale set by name, with whether each is running.
    pub async fn ci_list(
        &self,
        runs_as: Uuid,
        team: &str,
        prefix: &str,
    ) -> Result<Vec<(String, bool)>> {
        let machines = self.list_machines(&ci_principal(runs_as), team).await?;
        let mut seen = Vec::new();
        for machine in machines.into_iter().filter(|m| m.name.starts_with(prefix)) {
            let running = self.ci_refresh(&machine).await;
            seen.push((machine.name, running));
        }
        Ok(seen)
    }

    /// Asks the machine's host, because a guest that powers itself off tells nobody,
    /// and `machines.state` is only written on operations. If the host cannot answer,
    /// the last known state stands.
    async fn ci_refresh(&self, machine: &crate::registry::Machine) -> bool {
        let known = machine.state == "running";
        if machine.state == "creating" {
            return true;
        }
        let refreshed = async {
            let host = {
                let client = self.pool.get().await?;
                crate::registry::host_by_id(&*client, machine.host_id)
                    .await?
                    .ok_or_else(|| Error::NotFound("the machine's host".into()))?
            };
            let view = self
                .rpc
                .call(
                    &host,
                    &serde_json::json!({"op": "show", "name": machine.host_machine_name}),
                )
                .await?;
            let mut client = self.pool.get().await?;
            let tx = client.transaction().await?;
            let updated = self.write_back(&tx, machine.id, &view).await?;
            tx.commit().await?;
            Ok::<_, Error>(updated.state == "running")
        };
        match refreshed.await {
            Ok(running) => running,
            Err(error) => {
                eprintln!("hearth-control: CI machine {}: {error}", machine.name);
                known
            }
        }
    }
}

/// The person the operator names runs these machines, as an ordinary team member.
fn ci_principal(runs_as: Uuid) -> Principal {
    Principal::User {
        id: runs_as,
        instance_admin: false,
        via: crate::principal::Via::Internal,
    }
}

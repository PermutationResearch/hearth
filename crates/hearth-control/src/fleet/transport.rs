//! Attempt-bound execution through AgentBox. An SSH-shaped target is used by
//! existing tools for the login name only; its address or certificate grants
//! no authority to this backend. Every dispatch proves the current database
//! epoch and the exact backend ownership before invoking any worker command.
use std::time::Duration;

use tokio::sync::watch;
use tokio::time::{Instant, timeout_at};

use super::agentbox::{AgentBoxClient, Ownership};
use super::agentbox_io::{AgentBoxIo, AgentBoxIoConfig, WorkerOutput};
use super::store::{Attempt, FleetStore};
use crate::sshexec::{Output, SshTarget};
use crate::tools::MachineCommand;
use crate::{Error, Result};

#[derive(Clone)]
pub struct AgentBoxCommand {
    attempt: Attempt,
    store: FleetStore,
    client: AgentBoxClient,
    project_id: String,
    resource_id: String,
    io_config: AgentBoxIoConfig,
}

impl AgentBoxCommand {
    pub fn new(
        attempt: Attempt,
        store: FleetStore,
        client: AgentBoxClient,
        project_id: String,
        resource_id: String,
        io_config: AgentBoxIoConfig,
    ) -> Result<Self> {
        Ownership {
            attempt: attempt.id,
            epoch: attempt.epoch,
        }
        .validate()?;
        if project_id.is_empty()
            || project_id.len() > 200
            || resource_id.is_empty()
            || resource_id.len() > 200
            || !resource_id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
        {
            return Err(Error::Invalid(
                "AgentBox command requires a bound project and resource identity".into(),
            ));
        }
        AgentBoxIo::new(io_config.clone())?;
        Ok(Self {
            attempt,
            store,
            client,
            project_id,
            resource_id,
            io_config,
        })
    }

    async fn admit(&self) -> Result<()> {
        self.store.ensure_current(&self.attempt).await?;
        self.client.qualify().await?;
        let owned = self
            .client
            .inspect_owned_live(
                &self.project_id,
                Ownership {
                    attempt: self.attempt.id,
                    epoch: self.attempt.epoch,
                },
                &self.resource_id,
            )
            .await?
            .ok_or_else(|| {
                Error::NotFound("the attempt's owned AgentBox worker is unavailable".into())
            })?;
        if owned.id != self.resource_id || owned.status != "running" {
            return Err(Error::Conflict(
                "the owned AgentBox worker does not match this running execution environment"
                    .into(),
            ));
        }
        // The backend inspection awaited a network. Do not hand out execution
        // authority if that time consumed the attempt's lease or access changed.
        self.store.ensure_current(&self.attempt).await
    }
}

#[async_trait::async_trait]
impl MachineCommand for AgentBoxCommand {
    async fn run(
        &self,
        target: &SshTarget,
        script: &str,
        stdin: Option<Vec<u8>>,
        timeout: Duration,
        cancel: &mut watch::Receiver<bool>,
    ) -> Result<Output> {
        if target.user != self.io_config.login {
            return Err(Error::Denied(
                "AgentBox command login differs from the admitted person's account".into(),
            ));
        }
        if *cancel.borrow() {
            return Ok(Output {
                cancelled: true,
                ..Output::default()
            });
        }
        if timeout.is_zero() {
            return Ok(Output {
                timed_out: true,
                ..Output::default()
            });
        }
        let deadline =
            Instant::now() + timeout.min(Duration::from_secs(self.io_config.timeout_secs));
        let admitted = tokio::select! {
            result = timeout_at(deadline,self.admit()) => result,
            _ = cancel.changed() => return Ok(Output {cancelled:true,..Output::default()}),
        };
        match admitted {
            Ok(result) => result?,
            Err(_) => {
                return Ok(Output {
                    timed_out: true,
                    ..Output::default()
                });
            }
        }
        if *cancel.borrow() {
            return Ok(Output {
                cancelled: true,
                ..Output::default()
            });
        }
        let io = AgentBoxIo::new(self.io_config.clone())?;
        let args = vec![
            "/bin/bash".into(),
            "--noprofile".into(),
            "--norc".into(),
            "-c".into(),
            script.into(),
        ];
        let input = stdin.unwrap_or_default();
        let (signal, mut worker_cancel) = watch::channel(false);
        let execution = io.execute(&self.resource_id, &args, &input, &mut worker_cancel);
        tokio::pin!(execution);
        let mut timed_out = false;
        let mut cancelled = false;
        let result = tokio::select! {
            result=&mut execution => result,
            _=tokio::time::sleep_until(deadline) => {
                timed_out=true;
                let _=signal.send(true);
                execution.await
            },
            _=cancel.changed() => {
                cancelled=true;
                let _=signal.send(true);
                execution.await
            },
        };
        cancelled |= *cancel.borrow();
        let mut output = match result {
            Ok(worker) => command_output(worker, cancelled, timed_out),
            Err(_) if cancelled || timed_out => Output {
                cancelled,
                timed_out,
                ..Output::default()
            },
            Err(error) => return Err(error),
        };
        // A successful remote exit is evidence, not publication authority. The
        // caller must not commit success after lease expiry or revocation.
        if !output.completion_uncertain() {
            match timeout_at(deadline, self.store.ensure_current(&self.attempt)).await {
                Ok(Ok(())) => {}
                _ => {
                    output.status = None;
                }
            }
        }
        Ok(output)
    }
}

/// Convert observed CLI evidence without promoting uncertain or incomplete
/// output into a successful tool outcome. AgentBox CLI supplies no authenticated
/// process-group start/cleanup receipt, even when its command exits normally.
pub fn command_output(worker: WorkerOutput, cancelled: bool, timed_out: bool) -> Output {
    let uncertain = worker.uncertain
        || worker.truncated
        || cancelled
        || timed_out
        || worker.exit_code == Some(255);
    Output {
        stdout: worker.stdout,
        stderr: worker.stderr,
        status: if uncertain { None } else { worker.exit_code },
        timed_out,
        cancelled,
        // The IO contract reports truncation, not its exact byte count. One is
        // the known lower bound; status stays uncertain for incomplete evidence.
        dropped: usize::from(worker.truncated),
        group_started: false,
        cleanup_confirmed: false,
    }
}

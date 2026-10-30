//! Attempt-bound Heartbox execution through Hearth's native authenticated transport.
use super::heartbox::{HeartboxClient, HeartboxExecution, Ownership};
use super::store::{Attempt, FleetStore};
use crate::sshexec::{Output, SshTarget};
use crate::tools::MachineCommand;
use crate::{Error, Result};
use std::time::Duration;
use tokio::sync::watch;
use tokio::time::{Instant, timeout_at};
use uuid::Uuid;

#[derive(Clone, Debug)]
pub struct HeartboxIoConfig {
    pub login: String,
    pub expected_uid: u32,
    pub worker_home: String,
    pub workdir: String,
    pub timeout_secs: u64,
    pub max_output_bytes: usize,
}
impl HeartboxIoConfig {
    pub fn validate(&self) -> Result<()> {
        if self.expected_uid == 0
            || self.login == "root"
            || self.login.is_empty()
            || self.login.len() > 32
            || !self
                .login
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'_' | b'-'))
            || !self
                .login
                .bytes()
                .next()
                .is_some_and(|b| b.is_ascii_lowercase() || b == b'_')
            || !self.worker_home.starts_with('/')
            || !self.workdir.starts_with('/')
            || !(1..=3600).contains(&self.timeout_secs)
            || !(1024..=4 * 1024 * 1024).contains(&self.max_output_bytes)
        {
            return Err(Error::Invalid("Heartbox IO requires an admitted personal identity, absolute workspace and bounded execution".into()));
        }
        Ok(())
    }
}

#[derive(Clone)]
pub struct HeartboxCommand {
    attempt: Attempt,
    store: FleetStore,
    client: HeartboxClient,
    canonical: Uuid,
    resource_id: String,
    io: HeartboxIoConfig,
}
impl HeartboxCommand {
    pub fn new(
        attempt: Attempt,
        store: FleetStore,
        client: HeartboxClient,
        canonical: Uuid,
        resource_id: String,
        io: HeartboxIoConfig,
    ) -> Result<Self> {
        Ownership {
            attempt: attempt.id,
            epoch: attempt.epoch,
        }
        .validate()?;
        io.validate()?;
        if canonical.is_nil() || Uuid::parse_str(&resource_id).ok() != Some(attempt.id) {
            return Err(Error::Invalid(
                "Heartbox command requires its exact native machine identity".into(),
            ));
        }
        Ok(Self {
            attempt,
            store,
            client,
            canonical,
            resource_id,
            io,
        })
    }
    async fn admit(&self) -> Result<()> {
        self.store.ensure_current(&self.attempt).await?;
        let owned = self
            .client
            .inspect_owned_live(
                self.canonical,
                Ownership {
                    attempt: self.attempt.id,
                    epoch: self.attempt.epoch,
                },
                &self.resource_id,
            )
            .await?
            .ok_or_else(|| Error::NotFound("the attempt's Heartbox is unavailable".into()))?;
        if owned.status != "running" {
            return Err(Error::Conflict("the owned Heartbox is not running".into()));
        }
        self.store.ensure_current(&self.attempt).await
    }
}
#[async_trait::async_trait]
impl MachineCommand for HeartboxCommand {
    async fn run(
        &self,
        target: &SshTarget,
        script: &str,
        stdin: Option<Vec<u8>>,
        timeout: Duration,
        cancel: &mut watch::Receiver<bool>,
    ) -> Result<Output> {
        if target.user != self.io.login {
            return Err(Error::Denied(
                "Heartbox command login differs from its admitted person".into(),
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
        let input = stdin.unwrap_or_default();
        if script.contains('\0') || script.len() > 65_536 || input.len() > 64 * 1024 * 1024 {
            return Err(Error::Invalid(
                "Heartbox command/input exceeds execution bounds".into(),
            ));
        }
        let deadline = Instant::now() + timeout.min(Duration::from_secs(self.io.timeout_secs));
        let admitted = tokio::select! {
            result=timeout_at(deadline,self.admit())=>result,
            _=cancel.changed()=>return Ok(Output{cancelled:true,..Output::default()}),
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
        let (signal, mut flag) = watch::channel(false);
        let execution = self.client.execute(
            self.canonical,
            Ownership {
                attempt: self.attempt.id,
                epoch: self.attempt.epoch,
            },
            &self.resource_id,
            HeartboxExecution {
                user: Uuid::nil(),
                team: String::new(),
                resource: self.attempt.id,
                attempt: self.attempt.id,
                login: self.io.login.clone(),
                expected_uid: self.io.expected_uid,
                workdir: self.io.workdir.clone(),
                argv: vec![
                    "bash".into(),
                    "--noprofile".into(),
                    "--norc".into(),
                    "-c".into(),
                    script.into(),
                ],
                input,
                timeout: deadline.saturating_duration_since(Instant::now()),
            },
            &mut flag,
        );
        tokio::pin!(execution);
        let mut timed_out = false;
        let mut cancelled = false;
        let result = tokio::select! {
            result=&mut execution=>result,
            _=tokio::time::sleep_until(deadline)=>{timed_out=true;let _=signal.send(true);execution.await},
            _=cancel.changed()=>{cancelled=true;let _=signal.send(true);execution.await},
        };
        cancelled |= *cancel.borrow();
        let mut output = match result {
            Ok(output) => command_output(output, cancelled, timed_out),
            Err(_) if cancelled || timed_out => Output {
                cancelled,
                timed_out,
                ..Output::default()
            },
            Err(error) => return Err(error),
        };
        if output.stdout.len() > self.io.max_output_bytes
            || output.stderr.len() > self.io.max_output_bytes
        {
            output.stdout.truncate(self.io.max_output_bytes);
            output.stderr.truncate(self.io.max_output_bytes);
            output.dropped = output.dropped.max(1);
            output.status = None;
        }
        if !output.completion_uncertain()
            && !matches!(
                timeout_at(deadline, self.store.ensure_current(&self.attempt)).await,
                Ok(Ok(()))
            )
        {
            output.status = None;
        }
        Ok(output)
    }
}
/// Preserve native process evidence and refuse success after interruption or truncation.
pub fn command_output(mut output: Output, cancelled: bool, timed_out: bool) -> Output {
    output.cancelled |= cancelled;
    output.timed_out |= timed_out;
    if output.cancelled || output.timed_out || output.dropped > 0 {
        output.status = None;
    }
    output
}

//! Direct IO is deliberately separate from AgentBox's REST lifecycle. The
//! qualified CLI uses `shell BOX --user LOGIN --no-login --no-tmux -- ARGV`.
//! The host must hold a dedicated AgentBox home matching its REST hub; no
//! bearer credential is passed in argv or inherited from a person's shell.
//!
//! Supervision owns the local CLI process group and pipe IO, including on
//! cancellation or future drop. This does not join remote descendants.
//! Timeout/cancellation therefore returns an uncertain outcome. The scheduler
//! must fence the attempt and establish a stopped backend before reuse.
use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;

use serde::Deserialize;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::process::Command;
use tokio::sync::watch;

use crate::{Error, Result};

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AgentBoxIoConfig {
    pub executable: PathBuf,
    /// Dedicated operator-owned state, never the initiating person's host home.
    pub operator_home: PathBuf,
    /// Dedicated clean staging project on this transport host.
    pub project_dir: PathBuf,
    pub pinned_version: String,
    pub login: String,
    pub expected_uid: u32,
    pub worker_home: PathBuf,
    pub timeout_secs: u64,
    pub max_output_bytes: usize,
}

#[derive(Clone, Debug)]
pub struct AgentBoxIo {
    config: AgentBoxIoConfig,
}

#[derive(Debug)]
pub struct WorkerOutput {
    pub exit_code: Option<i32>,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    pub truncated: bool,
    /// True means transport interruption, not an application failure. Never
    /// automatically replay that command or report its effects as absent.
    pub uncertain: bool,
}

impl AgentBoxIo {
    pub fn new(config: AgentBoxIoConfig) -> Result<Self> {
        if !config.executable.is_absolute()
            || !config.operator_home.is_absolute()
            || !config.project_dir.is_absolute()
            || !config.worker_home.is_absolute()
            || config.expected_uid == 0
            || config.login == "root"
            || config.login.is_empty()
            || config.login.len() > 32
            || !config
                .login
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'_' | b'-'))
            || !config
                .login
                .bytes()
                .next()
                .is_some_and(|b| b.is_ascii_lowercase() || b == b'_')
            || !(1..=3600).contains(&config.timeout_secs)
            || !(1024..=64 * 1024 * 1024).contains(&config.max_output_bytes)
            || config.pinned_version.is_empty()
        {
            return Err(Error::Invalid("AgentBox IO needs absolute trusted paths, an unprivileged login/UID and bounded execution".into()));
        }
        Ok(Self { config })
    }

    pub async fn qualify(&self, cancelled: &mut watch::Receiver<bool>) -> Result<()> {
        let output = self.run_cli(&["--version".into()], &[], cancelled).await?;
        let version = std::str::from_utf8(&output.stdout).unwrap_or("").trim();
        if output.uncertain
            || output.truncated
            || output.exit_code != Some(0)
            || version != self.config.pinned_version
        {
            return Err(Error::Conflict(
                "AgentBox CLI does not match the qualified pinned release".into(),
            ));
        }
        Ok(())
    }

    /// Literal argv and binary stdin/stdout support commands and git bundles.
    /// The caller rechecks the run/attempt lease and REST ownership before this
    /// call, and records its execution intent in the authoritative journal.
    pub async fn execute(
        &self,
        box_id: &str,
        argv: &[String],
        input: &[u8],
        cancelled: &mut watch::Receiver<bool>,
    ) -> Result<WorkerOutput> {
        box_id_check(box_id)?;
        if argv.is_empty()
            || argv.len() > 256
            || argv.iter().map(String::len).sum::<usize>() > 65_536
            || argv.iter().any(|arg| arg.contains('\0'))
            || input.len() > 64 * 1024 * 1024
        {
            return Err(Error::Invalid(
                "AgentBox command/input exceeds execution bounds".into(),
            ));
        }
        self.qualify(cancelled).await?;
        let identity = self
            .shell(box_id, &["/usr/bin/id".into(), "-u".into()], &[], cancelled)
            .await?;
        let actual = std::str::from_utf8(&identity.stdout)
            .ok()
            .and_then(|s| s.trim().parse::<u32>().ok());
        if identity.uncertain
            || identity.truncated
            || identity.exit_code != Some(0)
            || actual != Some(self.config.expected_uid)
        {
            return Err(Error::Denied(
                "AgentBox worker does not run as the admitted person's Unix UID".into(),
            ));
        }
        let home = self
            .config
            .worker_home
            .to_str()
            .ok_or_else(|| Error::Invalid("worker home is not UTF-8".into()))?;
        let mut clean = vec![
            "/usr/bin/setpriv".into(),
            "--no-new-privs".into(),
            "/usr/bin/env".into(),
            "-i".into(),
            format!("HOME={home}"),
            format!("USER={}", self.config.login),
            format!("LOGNAME={}", self.config.login),
            "PATH=/usr/local/bin:/usr/bin:/bin".into(),
            "LANG=C.UTF-8".into(),
        ];
        clean.extend_from_slice(argv);
        self.shell(box_id, &clean, input, cancelled).await
    }

    async fn shell(
        &self,
        box_id: &str,
        argv: &[String],
        input: &[u8],
        cancelled: &mut watch::Receiver<bool>,
    ) -> Result<WorkerOutput> {
        let mut args = vec![
            "shell".into(),
            box_id.into(),
            "--user".into(),
            self.config.login.clone(),
            "--no-login".into(),
            "--no-tmux".into(),
            "--".into(),
        ];
        args.extend_from_slice(argv);
        self.run_cli(&args, input, cancelled).await
    }

    async fn run_cli(
        &self,
        args: &[String],
        input: &[u8],
        cancelled: &mut watch::Receiver<bool>,
    ) -> Result<WorkerOutput> {
        if *cancelled.borrow() {
            return Err(Error::Conflict(
                "fleet execution cancelled before dispatch".into(),
            ));
        }
        let mut command = Command::new(&self.config.executable);
        command
            .args(args)
            .current_dir(&self.config.project_dir)
            .env_clear()
            .env("HOME", &self.config.operator_home)
            .env("PATH", "/usr/local/bin:/usr/bin:/bin")
            .env("LANG", "C.UTF-8")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .process_group(0)
            .kill_on_drop(true);
        let mut child = command
            .spawn()
            .map_err(|_| Error::Host("AgentBox CLI could not be started".into()))?;
        let pid = child
            .id()
            .and_then(|id| i32::try_from(id).ok())
            .and_then(rustix::process::Pid::from_raw)
            .filter(|pid| *pid != rustix::process::Pid::INIT)
            .ok_or_else(|| Error::Internal("AgentBox CLI has no owned process identity".into()))?;
        // Group is declared after child, so its Drop signals the owned group
        // before Tokio drops/reaps the leader. The unreaped leader pins the
        // identity until group signalling, preventing process-ID reuse races.
        let mut group = LocalGroup(Some(pid));
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| Error::Internal("AgentBox stdout unavailable".into()))?;
        let stderr = child
            .stderr
            .take()
            .ok_or_else(|| Error::Internal("AgentBox stderr unavailable".into()))?;
        let mut stdin = child
            .stdin
            .take()
            .ok_or_else(|| Error::Internal("AgentBox stdin unavailable".into()))?;
        let limit = self.config.max_output_bytes;
        // These are owned futures, never spawned tasks. Dropping execute drops
        // all pipe IO immediately; no JoinHandle is detached by cancellation.
        let exchange = async {
            tokio::join!(
                async move {
                    let written = match stdin.write_all(input).await {
                        Ok(()) => stdin.shutdown().await,
                        Err(error) => Err(error),
                    };
                    // ChildStdin shutdown does not itself promise OS-pipe EOF.
                    // Close this owned handle before waiting for output/exit;
                    // a command reading stdin to EOF must be able to finish.
                    drop(stdin);
                    written
                },
                drain(stdout, limit),
                drain(stderr, limit),
            )
        };
        tokio::pin!(exchange);
        let exited = observe_leader_exit(pid);
        tokio::pin!(exited);
        let deadline = tokio::time::sleep(Duration::from_secs(self.config.timeout_secs));
        tokio::pin!(deadline);
        let mut transferred = None;
        let observed = loop {
            tokio::select! {
                data = &mut exchange, if transferred.is_none() => transferred = Some(data),
                result = &mut exited => break result.is_ok(),
                _ = &mut deadline => break false,
                _ = cancelled.changed() => break false,
            }
        };
        // Kill transport descendants even if the CLI exited normally. Observe
        // with WNOWAIT first: its PID cannot be reused before this group kill.
        // No remote process-cleanup claim follows from this local operation.
        let signalled = group.kill();
        let reaped = tokio::time::timeout(Duration::from_secs(2), child.wait()).await;
        let status = match reaped {
            Ok(Ok(status)) => Some(status),
            _ => None,
        };
        if transferred.is_none() {
            transferred = tokio::time::timeout(Duration::from_secs(2), &mut exchange)
                .await
                .ok();
        }
        let mut uncertain =
            !observed || !signalled || status.as_ref().is_none_or(|s| s.code().is_none());
        let (stdout, stderr, truncated) = match transferred {
            Some((written, out, err)) => {
                uncertain |= written.is_err() || out.is_err() || err.is_err();
                let (stdout, out_cut) = out.unwrap_or_default();
                let (stderr, err_cut) = err.unwrap_or_default();
                (stdout, stderr, out_cut || err_cut)
            }
            None => {
                uncertain = true;
                (Vec::new(), Vec::new(), false)
            }
        };
        Ok(WorkerOutput {
            exit_code: status.and_then(|s| s.code()),
            stdout,
            stderr,
            truncated,
            uncertain,
        })
    }
}

async fn drain(mut pipe: impl AsyncRead + Unpin, limit: usize) -> std::io::Result<(Vec<u8>, bool)> {
    let mut result = Vec::new();
    let mut chunk = [0u8; 8192];
    let mut truncated = false;
    loop {
        let n = pipe.read(&mut chunk).await?;
        if n == 0 {
            break;
        }
        let keep = n.min(limit.saturating_sub(result.len()));
        result.extend_from_slice(&chunk[..keep]);
        truncated |= keep < n;
    }
    Ok((result, truncated))
}
/// The leader remains unreaped while this guard is armed. Drop is synchronous
/// and runtime-independent; cancellation of the complete future cannot skip it.
struct LocalGroup(Option<rustix::process::Pid>);
impl LocalGroup {
    fn kill(&mut self) -> bool {
        let Some(pid) = self.0.take() else {
            return true;
        };
        rustix::process::kill_process_group(pid, rustix::process::Signal::KILL).is_ok()
    }
}
impl Drop for LocalGroup {
    fn drop(&mut self) {
        let _ = self.kill();
    }
}

async fn observe_leader_exit(pid: rustix::process::Pid) -> rustix::io::Result<()> {
    use rustix::process::{WaitId, WaitIdOptions, waitid};
    loop {
        match waitid(
            WaitId::Pid(pid),
            WaitIdOptions::EXITED | WaitIdOptions::NOHANG | WaitIdOptions::NOWAIT,
        ) {
            Ok(Some(_)) => return Ok(()),
            Ok(None) => {}
            Err(rustix::io::Errno::INTR) => continue,
            Err(error) => return Err(error),
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

fn box_id_check(id: &str) -> Result<()> {
    if id.is_empty()
        || id.len() > 200
        || !id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    {
        return Err(Error::Invalid("invalid AgentBox execution identity".into()));
    }
    Ok(())
}

//! Running commands in a machine for the agent (Threads plan T-D2): plain
//! OpenSSH, the same path people take. The control plane keeps one agent key
//! pair; each call gets its own five-minute certificate for the machine's
//! principal, and the machine's host key is pinned. Nothing new runs in the
//! guest.
//!
//! A command runs as `setsid -w sh -c` so it leads its own process group,
//! whose id it reports on its first stderr line. A timeout or a cancel kills
//! that whole group through a second connection, background children
//! included.

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;
use tokio::sync::watch;

use crate::{Error, Result};

/// Bytes kept from each of stdout and stderr; the rest is read and dropped.
const KEEP_BYTES: usize = 4 * 1024 * 1024;
const PGID_PREFIX: &str = "hearth-pgid=";

/// Where and how to reach one machine for one call.
#[derive(Clone, Debug)]
pub struct SshTarget {
    pub addr: SocketAddr,
    pub user: String,
    /// The guest's host key, `type base64 [comment]`, pinned.
    pub host_key: String,
    /// An OpenSSH certificate for the agent key, valid for this machine.
    pub certificate: String,
}

#[derive(Clone, Debug, Default)]
pub struct Output {
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    /// The command's exit status; `None` when it was killed or never ran.
    pub status: Option<i32>,
    pub timed_out: bool,
    pub cancelled: bool,
    /// Bytes past [`KEEP_BYTES`] that were dropped.
    pub dropped: usize,
    /// The process-group wrapper reported in: the command itself started.
    pub group_started: bool,
}

impl Output {
    /// SSH itself failed (connection, authentication, host key), as opposed
    /// to the command failing.
    pub fn ssh_failed(&self) -> bool {
        self.status == Some(255) && !self.timed_out && !self.cancelled && !self.group_started
    }
}

/// The agent's key pair, created on first use, readable only by the control
/// plane.
#[derive(Clone, Debug)]
pub struct AgentKey {
    key: PathBuf,
}

impl AgentKey {
    pub fn ensure(path: &Path) -> Result<AgentKey> {
        if !path.exists() {
            if let Some(dir) = path.parent() {
                std::fs::create_dir_all(dir)?;
            }
            let status = std::process::Command::new("ssh-keygen")
                .args(["-q", "-t", "ed25519", "-N", "", "-C", "hearth-agent", "-f"])
                .arg(path)
                .status()?;
            if !status.success() {
                return Err(Error::Internal(
                    "ssh-keygen could not create the agent key".into(),
                ));
            }
        }
        let public = std::fs::read_to_string(path.with_extension("pub"))
            .or_else(|_| std::fs::read_to_string(format!("{}.pub", path.display())))?;
        if public.trim().is_empty() {
            return Err(Error::Internal("the agent public key is empty".into()));
        }
        Ok(AgentKey {
            key: path.to_path_buf(),
        })
    }

    pub fn public_key(&self) -> Result<String> {
        Ok(
            std::fs::read_to_string(format!("{}.pub", self.key.display()))?
                .trim()
                .to_owned(),
        )
    }

    /// Run `script` (a shell command line for the login shell) on `target`.
    /// `stdin` is written and closed; `None` gives an empty stdin.
    pub async fn run(
        &self,
        target: &SshTarget,
        script: &str,
        stdin: Option<Vec<u8>>,
        timeout: Duration,
        cancel: &mut watch::Receiver<bool>,
    ) -> Result<Output> {
        let scratch = Scratch::new(target)?;
        let mut child = self
            .command(target, &scratch)
            .arg(script)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()?;
        let mut pipe_in = child.stdin.take().expect("stdin is piped");
        let input = stdin.unwrap_or_default();
        let writer = tokio::spawn(async move {
            let _ = pipe_in.write_all(&input).await;
            let _ = pipe_in.shutdown().await;
        });
        let stdout = tokio::spawn(read_capped(child.stdout.take().expect("stdout is piped")));
        // Stderr: the first line may be the process group id.
        let (pgid_tx, mut pgid_rx) = watch::channel(None::<i64>);
        let stderr = tokio::spawn(read_stderr(
            child.stderr.take().expect("stderr is piped"),
            pgid_tx,
        ));

        let mut output = Output::default();
        let waited = tokio::select! {
            status = child.wait() => Some(status?),
            _ = tokio::time::sleep(timeout) => { output.timed_out = true; None }
            _ = wait_true(cancel) => { output.cancelled = true; None }
        };
        if waited.is_none() {
            // Kill the whole group in the machine, then our end of the session.
            let pgid = *pgid_rx.borrow_and_update();
            if let Some(pgid) = pgid {
                let _ = self.kill_group(target, pgid).await;
            }
            let _ = child.kill().await;
        }
        output.status = waited.and_then(|s| s.code());
        output.group_started = pgid_rx.borrow().is_some();
        writer.abort();
        let (out, out_dropped) = stdout.await.unwrap_or_default();
        let (err, err_dropped) = stderr.await.unwrap_or_default();
        output.stdout = out;
        output.stderr = err;
        output.dropped = out_dropped + err_dropped;
        drop(scratch);
        Ok(output)
    }

    async fn kill_group(&self, target: &SshTarget, pgid: i64) -> Result<()> {
        let scratch = Scratch::new(target)?;
        let mut child = self
            .command(target, &scratch)
            .arg(format!("kill -KILL -- -{pgid} 2>/dev/null; true"))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()?;
        let _ = tokio::time::timeout(Duration::from_secs(15), child.wait()).await;
        Ok(())
    }

    fn command(&self, target: &SshTarget, scratch: &Scratch) -> Command {
        let mut command = Command::new("ssh");
        command
            .args(["-F", "/dev/null", "-i"])
            .arg(&self.key)
            .arg("-o")
            .arg(format!("CertificateFile={}", scratch.cert.display()))
            .arg("-o")
            .arg(format!(
                "UserKnownHostsFile={}",
                scratch.known_hosts.display()
            ))
            .args([
                "-o",
                "IdentitiesOnly=yes",
                "-o",
                "StrictHostKeyChecking=yes",
                "-o",
                "GlobalKnownHostsFile=/dev/null",
                "-o",
                "BatchMode=yes",
                "-o",
                "ConnectTimeout=15",
                "-o",
                "ServerAliveInterval=15",
                "-o",
                "LogLevel=ERROR",
                "-p",
            ])
            .arg(target.addr.port().to_string())
            .arg(format!("{}@{}", target.user, target.addr.ip()))
            .arg("--");
        command
    }
}

/// The wrapper that runs `command` in `workdir` as its own process group and
/// reports the group's id first on stderr.
pub fn group_script(workdir: &str, command: &str) -> String {
    format!(
        "cd -- {} && exec setsid -w sh -c 'printf \"{PGID_PREFIX}%s\\n\" $$ >&2; exec sh -c \"$1\"' sh {}",
        quote(workdir),
        quote(command)
    )
}

/// Single-quote for a POSIX shell.
pub fn quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', "'\\''"))
}

/// Per-call files: the certificate and the pinned host key. Removed on drop.
struct Scratch {
    dir: PathBuf,
    cert: PathBuf,
    known_hosts: PathBuf,
}

impl Scratch {
    fn new(target: &SshTarget) -> Result<Scratch> {
        let dir =
            std::env::temp_dir().join(format!("hearth-ssh-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir(&dir)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700))?;
        }
        let cert = dir.join("agent-cert.pub");
        std::fs::write(&cert, format!("{}\n", target.certificate.trim()))?;
        let known_hosts = dir.join("known_hosts");
        let key: Vec<&str> = target.host_key.split_whitespace().take(2).collect();
        if key.len() != 2 {
            return Err(Error::Invalid(
                "the machine's host key is not known yet".into(),
            ));
        }
        let host = if target.addr.port() == 22 {
            target.addr.ip().to_string()
        } else {
            format!("[{}]:{}", target.addr.ip(), target.addr.port())
        };
        std::fs::write(&known_hosts, format!("{host} {} {}\n", key[0], key[1]))?;
        Ok(Scratch {
            dir,
            cert,
            known_hosts,
        })
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

async fn read_capped(mut pipe: impl tokio::io::AsyncRead + Unpin) -> (Vec<u8>, usize) {
    let mut kept = Vec::new();
    let mut dropped = 0;
    let mut buffer = [0_u8; 16 * 1024];
    loop {
        match pipe.read(&mut buffer).await {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                let room = KEEP_BYTES.saturating_sub(kept.len());
                kept.extend_from_slice(&buffer[..n.min(room)]);
                dropped += n.saturating_sub(room);
            }
        }
    }
    (kept, dropped)
}

async fn read_stderr(
    pipe: impl tokio::io::AsyncRead + Unpin,
    pgid: watch::Sender<Option<i64>>,
) -> (Vec<u8>, usize) {
    let mut reader = BufReader::new(pipe);
    let mut first = String::new();
    let mut kept = Vec::new();
    if reader.read_line(&mut first).await.unwrap_or(0) > 0 {
        match first
            .trim_end()
            .strip_prefix(PGID_PREFIX)
            .and_then(|n| n.parse().ok())
        {
            Some(id) => {
                let _ = pgid.send(Some(id));
            }
            None => kept.extend_from_slice(first.as_bytes()),
        }
    }
    let (rest, dropped) = read_capped(reader).await;
    kept.extend_from_slice(&rest);
    (kept, dropped)
}

async fn wait_true(flag: &mut watch::Receiver<bool>) {
    loop {
        if *flag.borrow_and_update() {
            return;
        }
        if flag.changed().await.is_err() {
            std::future::pending::<()>().await;
        }
    }
}

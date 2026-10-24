//! Running commands in a machine for the agent (Threads plan T-D2): plain
//! OpenSSH, the same path people take. The control plane keeps one agent key
//! pair; each call gets its own five-minute certificate for the machine's
//! principal, and the machine's host key is pinned. Nothing new runs in the
//! guest.
//!
//! A command runs as `setsid -w sh -c` so it leads its own process group,
//! whose id it reports on its first stderr line. A timeout or a cancel kills
//! that group through a second channel authenticated before certificate expiry.
//! Failed cleanup is reported as uncertain.
//! Group cleanup does not join descendants that changed sessions. Ticket-bound
//! guest operations retain durable machine protection until qualified stop.

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;
use tokio::sync::watch;

use crate::{Error, Result};

mod duplex;
pub use duplex::{
    GUEST_RELAY_COMMAND, RELAY_STDERR_BYTES, RelayCompletion, RelayDuplex, RelayExit,
};

/// Bytes kept from each of stdout and stderr; the rest is read and dropped.
const KEEP_BYTES: usize = 4 * 1024 * 1024;
const PGID_PREFIX: &str = "hearth-pgid=";
/// How long a cancel or timeout waits for a starting command to report its
/// process group, so it can be ended rather than left running.
const GROUP_REPORT_WAIT: Duration = Duration::from_secs(10);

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
    /// The separately authenticated cleanup channel observed the group gone.
    /// This is process-group evidence, not an attestation for escaped descendants.
    pub cleanup_confirmed: bool,
}

impl Output {
    /// A mutating command has no reliable completion receipt. Absence of a
    /// numeric exit status includes a local SSH child terminated by signal.
    pub fn completion_uncertain(&self) -> bool {
        self.timed_out || self.cancelled || matches!(self.status, None | Some(255))
    }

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
    activity: Option<crate::service::GuestActivity>,
}

impl AgentKey {
    pub(crate) fn with_activity(mut self, activity: crate::service::GuestActivity) -> Self {
        self.activity = Some(activity);
        self
    }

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
            activity: None,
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
        if *cancel.borrow() {
            return Ok(Output {
                cancelled: true,
                ..Output::default()
            });
        }
        let scratch = Scratch::new(target)?;
        // A process-group exit cannot join descendants that changed sessions.
        // Keep this operation's durable hold even on a normal exit or confirmed
        // PGID cleanup; only a qualified whole-machine stop can release it.
        if let Some(activity) = &self.activity {
            activity.begin().await?;
        }
        // Authenticate cleanup while the certificate is valid. OpenSSH checks
        // expiry at login; this bounded, owned channel remains usable later.
        let mut cleanup = self
            .command(target, &scratch)
            .arg(CLEANUP_SCRIPT)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .ok();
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
            let mut pgid = *pgid_rx.borrow_and_update();
            if pgid.is_none() {
                // Cancelled or timed out before the group reported its id.
                // The command may already be starting on the machine, so
                // wait (bounded) for the report, or for ssh to end, rather
                // than leave it running.
                let _ = tokio::time::timeout(GROUP_REPORT_WAIT, async {
                    loop {
                        tokio::select! {
                            changed = pgid_rx.changed() => {
                                if changed.is_err() || pgid_rx.borrow().is_some() {
                                    break;
                                }
                            }
                            _ = child.wait() => break,
                        }
                    }
                })
                .await;
                pgid = *pgid_rx.borrow();
            }
            if let Some(channel) = cleanup.take() {
                output.cleanup_confirmed = finish_cleanup(channel, pgid).await;
            }
            let _ = child.kill().await;
        }
        if let Some(channel) = cleanup.take() {
            let _ = finish_cleanup(channel, None).await;
        }
        output.status = waited.and_then(|s| s.code());
        writer.abort();
        let _ = writer.await;
        let (out, out_dropped) = stdout.await.unwrap_or_default();
        let (err, err_dropped) = stderr.await.unwrap_or_default();
        // Fast commands may finish before the marker reader is scheduled.
        output.group_started = pgid_rx.borrow().is_some();
        output.stdout = out;
        output.stderr = err;
        output.dropped = out_dropped + err_dropped;
        drop(scratch);
        Ok(output)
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

/// [`group_script`] that first creates `${TMPDIR:-/tmp}/<marker>`, inside
/// the group, so what the command writes afterwards can be told apart by
/// its modification time (`bash`'s file records). File times come from a
/// coarse clock (a few milliseconds per tick), so the command starts 20 ms
/// later: a file it writes at once is still strictly newer than the marker.
pub fn marked_group_script(workdir: &str, command: &str, marker: &str) -> String {
    marked(workdir, command, marker, "")
}

/// The only directories a [`pinned_group_script`] command finds programs in:
/// the system's, which a person's session or project cannot write.
pub const PINNED_PATH: &str = "/run/current-system/sw/bin:/usr/bin:/bin";

/// [`marked_group_script`] for a command that runs without a person's
/// approval because it only reads (`read_only::command`). It runs with
/// [`PINNED_PATH`] and only `HOME`, `USER`, `LOGNAME`, `TMPDIR`, `LANG` and
/// `TERM`, so nothing earlier on the session's `PATH` (a project's
/// `node_modules/.bin`, say) can stand in for `ls` or `cat`, and no variable
/// such as `LD_PRELOAD` reaches it. `setsid` and `sh` are found there too.
pub fn pinned_group_script(workdir: &str, command: &str, marker: &str) -> String {
    marked(
        workdir,
        command,
        marker,
        &format!(
            "/usr/bin/env -i PATH={PINNED_PATH} HOME=\"$HOME\" USER=\"$USER\" LOGNAME=\"$LOGNAME\" \
             TMPDIR=\"${{TMPDIR:-/tmp}}\" LANG=C.UTF-8 TERM=dumb "
        ),
    )
}

fn marked(workdir: &str, command: &str, marker: &str, env: &str) -> String {
    format!(
        "cd -- {} && exec {env}setsid -w sh -c 'printf \"{PGID_PREFIX}%s\\n\" $$ >&2; : > \"${{TMPDIR:-/tmp}}/$2\" 2>/dev/null; sleep 0.02 2>/dev/null || sleep 1; exec sh -c \"$1\"' sh {} {}",
        quote(workdir),
        quote(command),
        quote(marker)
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
    // Probe a fixed-size marker, never an unbounded guest-controlled line.
    let mut first = Vec::with_capacity(128);
    while first.len() < 128 {
        let available = match reader.fill_buf().await {
            Ok(bytes) => bytes,
            Err(_) => break,
        };
        if available.is_empty() {
            break;
        }
        let n = available
            .iter()
            .position(|b| *b == b'\n')
            .map_or(available.len(), |n| n + 1)
            .min(128 - first.len());
        let ended = available[n - 1] == b'\n';
        first.extend_from_slice(&available[..n]);
        reader.consume(n);
        if ended {
            break;
        }
    }
    let id = std::str::from_utf8(&first)
        .ok()
        .and_then(|line| line.strip_suffix('\n'))
        .and_then(|line| line.strip_prefix(PGID_PREFIX))
        .and_then(|n| n.parse::<i64>().ok())
        .filter(|id| *id > 1);
    if let Some(id) = id {
        let _ = pgid.send(Some(id));
        read_capped(reader).await
    } else {
        // Prefix and remainder share one total byte budget.
        let room = KEEP_BYTES.saturating_sub(first.len());
        let mut kept = first;
        let mut dropped = 0_usize;
        let mut buffer = [0_u8; 16 * 1024];
        let mut remaining = room;
        loop {
            match reader.read(&mut buffer).await {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    let take = n.min(remaining);
                    kept.extend_from_slice(&buffer[..take]);
                    remaining -= take;
                    dropped = dropped.saturating_add(n - take);
                }
            }
        }
        (kept, dropped)
    }
}

// This helper has no authority except this person's existing SSH login. It
// receives only a validated group ID and exits on EOF when no cleanup is needed.
const CLEANUP_SCRIPT: &str = r#"IFS= read -r group || exit 0
case "$group" in ''|*[!0-9]*) exit 64;; esac
[ "$group" -gt 1 ] || exit 64
kill -KILL -- -"$group" 2>/dev/null || true
for attempt in 1 2 3 4 5 6 7 8 9 10; do
  kill -0 -- -"$group" 2>/dev/null || exit 0
  sleep 0.05
done
exit 1"#;

async fn finish_cleanup(mut child: tokio::process::Child, pgid: Option<i64>) -> bool {
    let requested = pgid.is_some();
    let result = tokio::time::timeout(Duration::from_secs(3), async {
        if let Some(mut input) = child.stdin.take() {
            if let Some(id) = pgid {
                input.write_all(format!("{id}\n").as_bytes()).await?;
            }
            input.shutdown().await?;
            drop(input);
        }
        child.wait().await
    })
    .await;
    match result {
        Ok(Ok(status)) => requested && status.success(),
        _ => {
            let _ = child.kill().await;
            let _ = child.wait().await;
            false
        }
    }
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

#[cfg(test)]
mod completion_tests {
    use super::Output;

    #[test]
    fn a_missing_exit_status_requires_reconciliation_after_remote_work_started() {
        let output = Output {
            group_started: true,
            ..Output::default()
        };
        assert!(
            output.completion_uncertain(),
            "a signaled SSH client cannot certify remote completion"
        );
    }

    #[test]
    fn ordinary_exit_codes_preserve_completed_command_results() {
        for status in [0, 1, 126, 127] {
            assert!(
                !Output {
                    status: Some(status),
                    ..Output::default()
                }
                .completion_uncertain()
            );
        }
        assert!(
            Output {
                status: Some(255),
                ..Output::default()
            }
            .completion_uncertain()
        );
    }
}

#[cfg(test)]
mod pgid_properties {
    use super::{PGID_PREFIX, read_stderr};
    use proptest::prelude::*;
    use tokio::sync::watch;

    fn run(input: &[u8]) -> (Option<i64>, Vec<u8>) {
        tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap()
            .block_on(async {
                let (tx, rx) = watch::channel(None);
                let (kept, _) = read_stderr(input, tx).await;
                let id = *rx.borrow();
                (id, kept)
            })
    }

    /// A group id, often near the edge between not a group (1 and below) and
    /// a group.
    fn id() -> impl Strategy<Value = i64> {
        prop_oneof![-3i64..4, -5i64..100_000]
    }

    /// A first stderr line: the marker, a near miss, or anything.
    fn first_line() -> impl Strategy<Value = Vec<u8>> {
        prop_oneof![
            id().prop_map(|n| format!("{PGID_PREFIX}{n}\n").into_bytes()),
            id().prop_map(|n| format!("{PGID_PREFIX}{n}").into_bytes()),
            id().prop_map(|n| format!("{PGID_PREFIX} {n}\n").into_bytes()),
            "[a-z=0-9]{0,20}\n".prop_map(String::into_bytes),
            prop::collection::vec(any::<u8>(), 0..40),
        ]
    }

    proptest! {
        /// A group is reported only for an exact marker line naming a real
        /// group (above 1), and no other byte of stderr is lost.
        #[test]
        fn only_an_exact_marker_names_a_group(
            first in first_line(),
            rest in prop::collection::vec(any::<u8>(), 0..200),
        ) {
            let input = [first.as_slice(), rest.as_slice()].concat();
            let (id, kept) = run(&input);
            // The stream's own first line (the two parts may join into one),
            // as far as the parser looks: through the first newline, at most
            // 128 bytes.
            let line = input
                .iter()
                .position(|b| *b == b'\n')
                .map_or(input.len(), |i| i + 1)
                .min(128);
            let marked = std::str::from_utf8(&input[..line])
                .ok()
                .and_then(|l| l.strip_suffix('\n'))
                .and_then(|l| l.strip_prefix(PGID_PREFIX))
                .and_then(|n| n.parse::<i64>().ok())
                .filter(|n| *n > 1);
            match marked {
                Some(n) => {
                    prop_assert_eq!(id, Some(n));
                    prop_assert_eq!(kept, input[line..].to_vec());
                }
                None => {
                    prop_assert_eq!(id, None);
                    prop_assert_eq!(kept, input);
                }
            }
        }
    }
}

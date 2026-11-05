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
/// Encoded script snapshots and their call proposals must fit in this bound.
#[cfg(feature = "script-exec")]
const SCRIPT_RESPONSE_BYTES: usize = hearth_script_experiment::protocol::MAX_RESPONSE_BYTES;
#[cfg(not(feature = "script-exec"))]
const SCRIPT_RESPONSE_BYTES: usize = 32 * 1024 * 1024;
#[cfg(feature = "script-exec")]
const SCRIPT_REQUEST_BYTES: usize = hearth_script_experiment::protocol::MAX_REQUEST_BYTES;
#[cfg(not(feature = "script-exec"))]
const SCRIPT_REQUEST_BYTES: usize = 24 * 1024 * 1024;
const SCRIPT_RUNNER: &str = "/usr/local/libexec/hearth-script 134217728";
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
        self.run_capped(target, script, stdin, timeout, cancel, KEEP_BYTES)
            .await
            .map(|(output, _)| output)
    }

    /// Exchange one bounded request with the fixed guest script runner.
    /// The returned proposal still requires Hearth admission and journaling.
    pub async fn run_script_runner(
        &self,
        target: &SshTarget,
        request: Vec<u8>,
        timeout: Duration,
        cancel: &mut watch::Receiver<bool>,
    ) -> Result<serde_json::Value> {
        if request.len() > SCRIPT_REQUEST_BYTES {
            return Err(Error::Invalid(
                "script runner request exceeds size limit".into(),
            ));
        }
        let (output, stdin_complete) = self
            .run_capped(
                target,
                &group_script("/", SCRIPT_RUNNER),
                Some(request),
                timeout,
                cancel,
                SCRIPT_RESPONSE_BYTES,
            )
            .await?;
        if output.status != Some(0)
            || output.timed_out
            || output.cancelled
            || output.dropped != 0
            || !stdin_complete
        {
            return Err(Error::Internal(
                "script runner did not return a complete successful response".into(),
            ));
        }
        tokio::task::spawn_blocking(move || serde_json::from_slice(&output.stdout))
            .await
            .map_err(|error| Error::Internal(format!("script response decoder failed: {error}")))?
            .map_err(|_| Error::Internal("script runner returned invalid JSON".into()))
    }

    /// Exchange and validate a cell-bound response. Tool admission remains separate.
    #[cfg(feature = "script-exec")]
    pub async fn run_verified_script_runner(
        &self,
        target: &SshTarget,
        request: Vec<u8>,
        cell_id: u64,
        timeout: Duration,
        cancel: &mut watch::Receiver<bool>,
    ) -> Result<hearth_script_experiment::protocol::ValidatedResponse> {
        if request.len() > SCRIPT_REQUEST_BYTES {
            return Err(Error::Invalid(
                "script runner request exceeds size limit".into(),
            ));
        }
        let request = tokio::task::spawn_blocking(move || {
            let parsed: serde_json::Value = serde_json::from_slice(&request)
                .map_err(|_| Error::Invalid("invalid script runner request".into()))?;
            if parsed["cell_id"].as_u64() != Some(cell_id) {
                return Err(Error::Invalid("script runner request cell mismatch".into()));
            }
            Ok(request)
        })
        .await
        .map_err(|error| Error::Internal(format!("script request validator failed: {error}")))??;
        let response = self
            .run_script_runner(target, request, timeout, cancel)
            .await?;
        tokio::task::spawn_blocking(move || {
            hearth_script_experiment::protocol::validate_response(response, cell_id)
        })
        .await
        .map_err(|error| Error::Internal(format!("script response validator failed: {error}")))?
        .map_err(|error| Error::Internal(format!("invalid script runner response: {error}")))
    }

    async fn run_capped(
        &self,
        target: &SshTarget,
        script: &str,
        stdin: Option<Vec<u8>>,
        timeout: Duration,
        cancel: &mut watch::Receiver<bool>,
        stdout_limit: usize,
    ) -> Result<(Output, bool)> {
        if *cancel.borrow() {
            return Ok((
                Output {
                    cancelled: true,
                    ..Output::default()
                },
                false,
            ));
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
        let mut writer = tokio::spawn(async move {
            pipe_in.write_all(&input).await?;
            pipe_in.shutdown().await
        });
        let stdout = tokio::spawn(read_stdout(
            child.stdout.take().expect("stdout is piped"),
            stdout_limit,
        ));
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
        let stdin_complete = match tokio::time::timeout(Duration::from_secs(1), &mut writer).await {
            Ok(Ok(Ok(()))) => true,
            Ok(_) => false,
            Err(_) => {
                writer.abort();
                let _ = writer.await;
                false
            }
        };
        let stdout = stdout
            .await
            .map_err(|error| Error::Internal(format!("SSH stdout reader failed: {error}")));
        let (err, err_dropped) = stderr.await.unwrap_or_default();
        let (out, out_dropped) = stdout??;
        // Fast commands may finish before the marker reader is scheduled.
        output.group_started = pgid_rx.borrow().is_some();
        output.stdout = out;
        output.stderr = err;
        output.dropped = out_dropped + err_dropped;
        drop(scratch);
        Ok((output, stdin_complete))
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

async fn read_stdout(
    mut pipe: impl tokio::io::AsyncRead + Unpin,
    limit: usize,
) -> std::io::Result<(Vec<u8>, usize)> {
    let mut kept = Vec::new();
    let mut dropped = 0usize;
    let mut buffer = [0u8; 16 * 1024];
    loop {
        let n = pipe.read(&mut buffer).await?;
        if n == 0 {
            break;
        }
        let count = n.min(limit.saturating_sub(kept.len()));
        kept.extend_from_slice(&buffer[..count]);
        dropped = dropped.saturating_add(n - count);
    }
    Ok((kept, dropped))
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

/// Where a detached call keeps its files on the machine, under the login's
/// home (docs/plans/detached-tool-calls.md, D1).
pub const CALLS_DIR: &str = "$HOME/.local/state/hearth/calls";
/// Bytes a detached call's report keeps from each end of stdout and stderr.
pub const REPORT_END_BYTES: u64 = 64 * 1024;
const REPORT_HEADER: &[u8] = b"hearth-report 1\n";
const REPORT_MISSING: &[u8] = b"hearth-report-missing\n";
const CALL_ABSENT: &[u8] = b"hearth-absent\n";

/// The name of a detached call's directory: 32 hex digits of
/// `sha256(thread ":" call)`, so the model's call id never reaches a path
/// and any control plane can find the directory from the journal alone.
pub fn call_key(thread: uuid::Uuid, call_id: &str) -> String {
    use sha2::{Digest, Sha256};
    let digest = Sha256::digest(format!("{thread}:{call_id}"));
    digest[..16].iter().map(|b| format!("{b:02x}")).collect()
}

/// The file-record marker of a detached call, in `${TMPDIR:-/tmp}` as
/// [`marked_group_script`]'s is, but named by the call so a reattaching
/// control plane lists the same files.
pub fn call_marker(key: &str) -> String {
    format!("hearth-bash-{key}")
}

/// Waits for a call's group to report, reports it as [`group_script`] does,
/// waits for the group leader to end (its `flock`), then writes the call's
/// report once and prints it. `$d` is the call's directory.
const WAIT_AND_REPORT: &str = r#"i=0
while [ ! -s "$d/pgid" ] && [ ! -e "$d/status" ] && [ "$i" -lt 500 ]; do
  i=$((i + 1)); sleep 0.01 2>/dev/null || sleep 1
done
[ -s "$d/pgid" ] && printf 'hearth-pgid=%s\n' "$(cat "$d/pgid")" >&2
flock -s "$d/lock" true 2>/dev/null
r="$d/report"
if [ ! -s "$r" ]; then
  {
    printf 'hearth-report 1\n'
    if [ -s "$d/status" ]; then printf 'status %s\n' "$(cat "$d/status")"; else printf 'status none\n'; fi
    for f in out err; do
      n=$(wc -c < "$d/$f" 2>/dev/null) || n=0
      n=$((n + 0))
      h=$n; [ "$h" -gt @END@ ] && h=@END@
      t=$((n - h)); [ "$t" -gt @END@ ] && t=@END@
      printf '%s %s %s %s\n' "$f" "$n" "$h" "$t"
      if [ "$h" -gt 0 ]; then head -c "$h" "$d/$f"; fi
      if [ "$t" -gt 0 ]; then tail -c "$t" "$d/$f"; fi
    done
  } > "$r.t" && mv -f "$r.t" "$r"
fi
if [ -s "$r" ]; then rm -f "$d/out" "$d/err"; cat "$r"; else printf 'hearth-report-missing\n'; fi"#;

/// Starts `$2` detached in the call directory `$1`, unless that directory
/// already exists (`mkdir` is the once-only guard), then waits and reports.
/// The wrapper holds `lock` for its lifetime; the command runs with that
/// descriptor closed, so its descendants never make the call look alive.
/// Directories more than 7 days old whose lock is free are swept first.
const LAUNCH: &str = r#"c="@CALLS@"; d="$c/$1"
mkdir -p "$c" 2>/dev/null && chmod 700 "${c%/*}" "$c" 2>/dev/null
find "$c" -mindepth 1 -maxdepth 1 -type d -mtime +7 -exec sh -c 'flock -n "$1/lock" rm -rf -- "$1"' sh {} \; 2>/dev/null
if mkdir -m 700 "$d" 2>/dev/null; then
  : > "${TMPDIR:-/tmp}/$3" 2>/dev/null
  sleep 0.02 2>/dev/null || sleep 1
  setsid sh -c 'exec 9>"$1/lock"; flock 9 || exit 70
printf %s "$$" > "$1/pgid.t" && mv -f "$1/pgid.t" "$1/pgid"
sh -c "$2" < /dev/null > "$1/out" 2> "$1/err" 9>&-
s=$?
printf %s "$s" > "$1/status.t" && mv -f "$1/status.t" "$1/status"' sh "$d" "$2" < /dev/null > /dev/null 2>&1 &
fi
"#;

fn with_paths(script: &str) -> String {
    script
        .replace("@CALLS@", CALLS_DIR)
        .replace("@END@", &REPORT_END_BYTES.to_string())
}

/// Run `command` in `workdir` detached from this SSH channel
/// (docs/plans/detached-tool-calls.md): its exit status and output go to
/// the call's directory `key`, and the channel prints the call's report
/// ([`read_report`]) once the command has ended. Should the channel or the
/// control plane go away first, [`reattach_script`] collects the report.
pub fn detached_script(workdir: &str, command: &str, key: &str) -> String {
    let launch = with_paths(&format!("{LAUNCH}{WAIT_AND_REPORT}"));
    format!(
        "cd -- {} && exec sh -c {} sh {} {} {}",
        quote(workdir),
        quote(&launch),
        quote(key),
        quote(command),
        quote(&call_marker(key))
    )
}

/// Wait for and print the report of the detached call `key`, or
/// `hearth-absent` when the machine has no directory for it.
pub fn reattach_script(key: &str) -> String {
    let reattach = with_paths(&format!(
        "d=\"@CALLS@/$1\"\n[ -d \"$d\" ] || {{ printf 'hearth-absent\\n'; exit 0; }}\n{WAIT_AND_REPORT}"
    ));
    format!("exec sh -c {} sh {}", quote(&reattach), quote(key))
}

/// What a detached call's channel printed.
#[derive(Debug)]
pub enum Report {
    /// The call's result: the command's own status and output, with what
    /// the report left out of the middle counted in `dropped`. `status` is
    /// `None` when the group ended without recording one (it was killed).
    Ended(Output),
    /// The machine has no directory for the call.
    Absent,
    /// No report: the channel ended first, or the script failed before
    /// starting the command (`cd`). The channel's own output, unchanged.
    Channel(Output),
}

/// Read what [`detached_script`] or [`reattach_script`] printed. The
/// channel's flags (timed out, cancelled, cleanup) carry over.
pub fn read_report(mut channel: Output) -> Report {
    if channel.stdout == CALL_ABSENT {
        return Report::Absent;
    }
    if channel.stdout == REPORT_MISSING {
        channel.stdout.clear();
        channel.status = None;
        return Report::Channel(channel);
    }
    let Some(body) = channel.stdout.strip_prefix(REPORT_HEADER) else {
        return Report::Channel(channel);
    };
    let Some((status, mut rest)) = line(body) else {
        return Report::Channel(channel);
    };
    let status = match status.strip_prefix("status ") {
        Some("none") => None,
        Some(n) => match n.parse::<i32>() {
            Ok(n) => Some(n),
            Err(_) => return Report::Channel(channel),
        },
        None => return Report::Channel(channel),
    };
    let mut streams = Vec::with_capacity(2);
    for name in ["out", "err"] {
        let Some((header, after)) = line(rest) else {
            return Report::Channel(channel);
        };
        let fields: Vec<u64> = match header.strip_prefix(name).map(str::split_whitespace) {
            Some(fields) => match fields
                .map(str::parse::<u64>)
                .collect::<std::result::Result<Vec<u64>, _>>()
            {
                Ok(fields) => fields,
                Err(_) => return Report::Channel(channel),
            },
            None => return Report::Channel(channel),
        };
        let &[size, head, tail] = fields.as_slice() else {
            return Report::Channel(channel);
        };
        let kept = head.saturating_add(tail);
        if kept > size || kept > after.len() as u64 {
            return Report::Channel(channel);
        }
        let (bytes, next) = after.split_at(kept as usize);
        streams.push((bytes.to_vec(), (size - kept) as usize));
        rest = next;
    }
    if !rest.is_empty() {
        return Report::Channel(channel);
    }
    let (err, err_dropped) = streams.pop().expect("two streams");
    let (out, out_dropped) = streams.pop().expect("two streams");
    // Anything the script itself said on stderr stays visible.
    let mut stderr = err;
    stderr.extend_from_slice(&channel.stderr);
    Report::Ended(Output {
        stdout: out,
        stderr,
        status,
        dropped: channel.dropped + out_dropped + err_dropped,
        ..channel
    })
}

fn line(bytes: &[u8]) -> Option<(&str, &[u8])> {
    let end = bytes.iter().position(|b| *b == b'\n')?;
    Some((std::str::from_utf8(&bytes[..end]).ok()?, &bytes[end + 1..]))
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

#[cfg(test)]
mod report_tests {
    use super::{Output, Report, call_key, read_report};
    use proptest::prelude::*;

    fn channel(stdout: &[u8]) -> Output {
        Output {
            stdout: stdout.to_vec(),
            status: Some(0),
            group_started: true,
            ..Output::default()
        }
    }

    #[test]
    fn a_report_gives_the_commands_own_status_and_output() {
        let Report::Ended(output) = read_report(channel(
            b"hearth-report 1\nstatus 3\nout 6 6 0\nhello\nerr 0 0 0\n",
        )) else {
            panic!("a whole report is read");
        };
        assert_eq!(
            output.status,
            Some(3),
            "the command's status, not the channel's"
        );
        assert_eq!(output.stdout, b"hello\n");
        assert!(output.stderr.is_empty());
        assert_eq!(output.dropped, 0);
        assert!(output.group_started, "the channel's flags carry over");
    }

    #[test]
    fn the_middle_a_report_left_out_is_counted_as_dropped() {
        let Report::Ended(output) = read_report(channel(
            b"hearth-report 1\nstatus 0\nout 100 2 3\nabxyzerr 7 4 3\n1234567",
        )) else {
            panic!("a whole report is read");
        };
        assert_eq!(output.stdout, b"abxyz");
        assert_eq!(output.stderr, b"1234567");
        assert_eq!(output.dropped, 95, "100 - 5 bytes of stdout were not sent");
    }

    #[test]
    fn a_group_that_recorded_no_status_ended_killed() {
        let Report::Ended(output) = read_report(channel(
            b"hearth-report 1\nstatus none\nout 0 0 0\nerr 0 0 0\n",
        )) else {
            panic!("a whole report is read");
        };
        assert_eq!(output.status, None);
        assert!(
            output.completion_uncertain(),
            "a killed group is never `done`"
        );
    }

    #[test]
    fn a_missing_report_is_uncertain_and_absence_is_its_own_answer() {
        let Report::Channel(output) = read_report(channel(b"hearth-report-missing\n")) else {
            panic!("no report");
        };
        assert!(output.completion_uncertain());
        assert!(matches!(
            read_report(channel(b"hearth-absent\n")),
            Report::Absent
        ));
    }

    #[test]
    fn output_that_is_not_a_report_is_the_channels_own() {
        let mut cd_failed = channel(b"");
        cd_failed.status = Some(1);
        cd_failed.stderr = b"cd: no such directory\n".to_vec();
        let Report::Channel(output) = read_report(cd_failed) else {
            panic!("no report");
        };
        assert_eq!(output.status, Some(1));
        for torn in [
            &b"hearth-report 1\nstatus 0\nout 9 9 0\nshort"[..],
            b"hearth-report 1\nstatus 0\nout 1 1 0\nxerr 0 0 0\ntrailing",
            b"hearth-report 1\nstatus zero\nout 0 0 0\nerr 0 0 0\n",
            b"hearth-report 1\nstatus 0\nout 1 2 0\nxyerr 0 0 0\n",
        ] {
            assert!(
                matches!(read_report(channel(torn)), Report::Channel(_)),
                "{:?}",
                String::from_utf8_lossy(torn)
            );
        }
    }

    proptest! {
        /// A call's directory name is 32 lowercase hex digits whatever the
        /// model put in its call id, and differs between threads.
        #[test]
        fn a_call_key_is_a_plain_fixed_length_name(call in any::<String>(), a in any::<u128>(), b in any::<u128>()) {
            let (a, b) = (uuid::Uuid::from_u128(a), uuid::Uuid::from_u128(b));
            let key = call_key(a, &call);
            prop_assert_eq!(key.len(), 32);
            prop_assert!(key.bytes().all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f')), "{}", key);
            prop_assert_eq!(&key, &call_key(a, &call));
            if a != b {
                prop_assert_ne!(key, call_key(b, &call));
            }
        }

        /// Any two streams survive a report whole when they fit, and as
        /// their two ends otherwise.
        #[test]
        fn a_report_keeps_both_ends_of_each_stream(
            out in prop::collection::vec(any::<u8>(), 0..300),
            err in prop::collection::vec(any::<u8>(), 0..300),
            end in 1usize..200,
            status in prop::option::of(0i32..256),
        ) {
            let mut report = b"hearth-report 1\n".to_vec();
            report.extend_from_slice(match status {
                Some(n) => format!("status {n}\n"),
                None => "status none\n".to_owned(),
            }.as_bytes());
            let mut expected = Vec::new();
            for (name, bytes) in [("out", &out), ("err", &err)] {
                let head = bytes.len().min(end);
                let tail = (bytes.len() - head).min(end);
                report.extend_from_slice(format!("{name} {} {head} {tail}\n", bytes.len()).as_bytes());
                let kept = [&bytes[..head], &bytes[bytes.len() - tail..]].concat();
                report.extend_from_slice(&kept);
                expected.push((kept, bytes.len() - head - tail));
            }
            let Report::Ended(output) = read_report(channel(&report)) else {
                return Err(TestCaseError::fail("a whole report is read"));
            };
            prop_assert_eq!(output.status, status);
            prop_assert_eq!(&output.stdout, &expected[0].0);
            prop_assert_eq!(&output.stderr, &expected[1].0);
            prop_assert_eq!(output.dropped, expected[0].1 + expected[1].1);
        }
    }
}

/// The detached scripts run here under `sh`, with a home of their own, as
/// the machine's login shell would run them. Linux only: they need
/// `setsid` and util-linux `flock`, as the guest image has.
#[cfg(all(test, target_os = "linux"))]
mod detached_script_tests {
    use super::{Output, Report, call_marker, detached_script, read_report, reattach_script};
    use std::path::{Path, PathBuf};
    use std::process::Command;
    use std::time::{Duration, Instant};

    struct Home(PathBuf);

    impl Home {
        fn new() -> Home {
            let dir = std::env::temp_dir()
                .join(format!("hearth-detached-{}", uuid::Uuid::new_v4().simple()));
            std::fs::create_dir_all(dir.join("work")).unwrap();
            Home(dir)
        }

        fn work(&self) -> String {
            self.0.join("work").display().to_string()
        }

        fn call(&self, key: &str) -> PathBuf {
            self.0.join(".local/state/hearth/calls").join(key)
        }

        fn run(&self, script: &str) -> Output {
            let out = Command::new("sh")
                .arg("-c")
                .arg(script)
                .env("HOME", &self.0)
                .env("TMPDIR", &self.0)
                .output()
                .unwrap();
            // The first stderr line is the group report, as `run` strips it.
            let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
            let rest = match stderr.split_once('\n') {
                Some((first, rest)) if first.starts_with("hearth-pgid=") => rest.to_owned(),
                _ => stderr,
            };
            Output {
                stdout: out.stdout,
                stderr: rest.into_bytes(),
                status: out.status.code(),
                group_started: true,
                ..Output::default()
            }
        }

        fn ended(&self, script: &str) -> Output {
            match read_report(self.run(script)) {
                Report::Ended(output) => output,
                other => panic!("expected a report: {other:?}"),
            }
        }
    }

    impl Drop for Home {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn until(what: &str, done: impl Fn() -> bool) {
        let start = Instant::now();
        while !done() {
            assert!(start.elapsed() < Duration::from_secs(10), "{what}");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn alive(path: &Path) -> bool {
        // `flock -n` takes the lock only when no wrapper holds it.
        !Command::new("flock")
            .arg("-n")
            .arg(path)
            .arg("true")
            .status()
            .unwrap()
            .success()
    }

    #[test]
    fn a_detached_call_reports_its_status_output_and_marker() {
        let home = Home::new();
        let output = home.ended(&detached_script(
            &home.work(),
            "pwd; printf oops >&2; exit 3",
            "k1",
        ));
        assert_eq!(output.status, Some(3));
        assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), home.work());
        assert_eq!(output.stderr, b"oops");
        assert!(
            home.0.join(call_marker("k1")).exists(),
            "the file-record marker"
        );
        let dir = home.call("k1");
        assert!(
            dir.join("report").exists(),
            "the report outlives the channel"
        );
        assert!(
            !dir.join("out").exists() && !dir.join("err").exists(),
            "the full output does not"
        );
    }

    #[test]
    fn a_reattached_call_gets_the_same_report_and_runs_nothing_again() {
        let home = Home::new();
        let first = home.ended(&detached_script(
            &home.work(),
            "echo ran >> runs.log; echo once",
            "k2",
        ));
        let again = home.ended(&reattach_script("k2"));
        assert_eq!((first.status, &first.stdout), (again.status, &again.stdout));
        let relaunch = home.ended(&detached_script(
            &home.work(),
            "echo ran >> runs.log; echo twice",
            "k2",
        ));
        assert_eq!(
            relaunch.stdout, b"once\n",
            "an existing directory is never launched again"
        );
        assert_eq!(
            std::fs::read_to_string(home.0.join("work/runs.log")).unwrap(),
            "ran\n"
        );
    }

    #[test]
    fn a_call_outlives_its_channel_and_is_collected_later() {
        let home = Home::new();
        let gate = home.0.join("gate");
        let mut channel = Command::new("sh")
            .arg("-c")
            .arg(detached_script(
                &home.work(),
                &format!(
                    "while [ ! -e '{}' ]; do sleep 0.05; done; echo finished",
                    gate.display()
                ),
                "k3",
            ))
            .env("HOME", &home.0)
            .env("TMPDIR", &home.0)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();
        until("the wrapper reports its group", || {
            home.call("k3").join("pgid").exists()
        });
        // The control plane goes away: its channel dies with it.
        channel.kill().unwrap();
        channel.wait().unwrap();
        assert!(
            alive(&home.call("k3").join("lock")),
            "the command keeps running"
        );
        std::fs::write(&gate, "").unwrap();
        let output = home.ended(&reattach_script("k3"));
        assert_eq!(output.status, Some(0));
        assert_eq!(output.stdout, b"finished\n");
    }

    #[test]
    fn a_group_killed_before_it_recorded_a_status_reports_none() {
        let home = Home::new();
        let mut channel = Command::new("sh")
            .arg("-c")
            .arg(detached_script(&home.work(), "sleep 33", "k4"))
            .env("HOME", &home.0)
            .env("TMPDIR", &home.0)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let pgid = home.call("k4").join("pgid");
        until("the wrapper reports its group", || pgid.exists());
        let group = std::fs::read_to_string(&pgid).unwrap();
        Command::new("kill")
            .args(["-KILL", "--", &format!("-{group}")])
            .status()
            .unwrap();
        channel.wait().unwrap();
        let output = home.ended(&reattach_script("k4"));
        assert_eq!(output.status, None);
        assert!(output.completion_uncertain());
    }

    #[test]
    fn descendants_of_the_command_do_not_hold_the_call_open() {
        let home = Home::new();
        let start = Instant::now();
        let output = home.ended(&detached_script(
            &home.work(),
            "sleep 31 > /dev/null 2>&1 & echo leader done",
            "k5",
        ));
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "the report waits only for the leader"
        );
        assert_eq!(output.stdout, b"leader done\n");
        let _ = Command::new("pkill").args(["-f", "^sleep 31$"]).status();
    }

    #[test]
    fn a_call_the_machine_has_no_directory_for_is_absent() {
        let home = Home::new();
        assert!(matches!(
            read_report(home.run(&reattach_script("never"))),
            Report::Absent
        ));
    }

    #[test]
    fn a_missing_working_directory_fails_before_launching() {
        let home = Home::new();
        let Report::Channel(output) =
            read_report(home.run(&detached_script("/nonexistent/hearth", "echo hi", "k6")))
        else {
            panic!("no report without a working directory");
        };
        assert_ne!(output.status, Some(0));
        assert!(!home.call("k6").exists(), "nothing was launched");
    }

    #[test]
    fn old_finished_calls_are_swept_and_running_ones_kept() {
        let home = Home::new();
        home.ended(&detached_script(&home.work(), "true", "old"));
        let calls = home.0.join(".local/state/hearth/calls");
        let busy = calls.join("busy");
        std::fs::create_dir_all(&busy).unwrap();
        let mut holder = Command::new("flock")
            .arg(busy.join("lock"))
            .args(["sleep", "32"])
            .spawn()
            .unwrap();
        until("the holder takes the lock", || alive(&busy.join("lock")));
        for dir in ["old", "busy"] {
            assert!(
                Command::new("touch")
                    .args(["-d", "8 days ago"])
                    .arg(calls.join(dir))
                    .status()
                    .unwrap()
                    .success()
            );
        }
        home.ended(&detached_script(&home.work(), "true", "new"));
        assert!(
            !calls.join("old").exists(),
            "a free directory over 7 days old is swept"
        );
        assert!(busy.exists(), "a held one is not");
        assert!(calls.join("new").exists());
        holder.kill().unwrap();
        holder.wait().unwrap();
    }
}

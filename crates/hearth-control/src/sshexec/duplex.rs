//! Owned per-person SSH transport for the fixed guest relay.

use super::*;
use std::sync::Arc;
use tokio::process::{Child, ChildStdin, ChildStdout};
use tokio::sync::Mutex;
use tokio::task::JoinHandle;

/// Fixed root-managed guest entry point. Repository executables are never selected.
pub const GUEST_RELAY_COMMAND: &str =
    "/usr/local/libexec/hearth-guest-launcher relay --socket /run/hearth-provider/control.sock";
pub const RELAY_STDERR_BYTES: usize = 64 * 1024;

/// Local SSH transport completion, never an attestation of guest cgroup cleanup.
#[derive(Clone, Debug)]
pub struct RelayExit {
    pub status: Option<i32>,
    pub stop_requested: bool,
    pub stderr: Vec<u8>,
    pub dropped: usize,
    pub stderr_incomplete: bool,
}

/// An awaitable local completion seam that remains usable after transport drop.
#[derive(Clone)]
pub struct RelayCompletion {
    task: Arc<Mutex<Option<JoinHandle<()>>>>,
    outcome: watch::Receiver<Option<std::result::Result<RelayExit, String>>>,
}

impl RelayCompletion {
    pub async fn wait(self) -> Result<RelayExit> {
        // Keep the handle in its shared slot while awaiting it. Cancelling a
        // waiter releases the lock without detaching/losing the join handle.
        let mut task = self.task.lock().await;
        if let Some(handle) = task.as_mut() {
            let joined = handle.await;
            *task = None;
            joined.map_err(|e| Error::Internal(format!("SSH relay supervisor failed: {e}")))?;
        }
        let outcome = self.outcome.borrow().clone();
        match outcome {
            Some(Ok(exit)) => Ok(exit),
            Some(Err(error)) => Err(Error::Internal(error)),
            None => Err(Error::Internal("SSH relay completion missing".into())),
        }
    }
}

/// Owns the local transport until explicit join or drop-initiated stop.
pub struct RelayDuplex {
    stdin: Option<ChildStdin>,
    stdout: Option<ChildStdout>,
    process_id: u32,
    stop: watch::Sender<bool>,
    completion: RelayCompletion,
}

impl RelayDuplex {
    pub fn take_stdin(&mut self) -> Option<ChildStdin> {
        self.stdin.take()
    }
    pub fn take_stdout(&mut self) -> Option<ChildStdout> {
        self.stdout.take()
    }
    pub fn process_id(&self) -> u32 {
        self.process_id
    }
    pub fn completion(&self) -> RelayCompletion {
        self.completion.clone()
    }
    /// Close pipes still retained here and join natural local SSH completion.
    /// The caller must finish/close any extracted input pipe before this wait.
    pub async fn wait(mut self) -> Result<RelayExit> {
        self.stdin.take();
        self.stdout.take();
        self.completion().wait().await
    }
    /// Stop and join local SSH, regardless of extracted protocol pipe ownership.
    /// Guest termination still requires the root daemon's independent attestation.
    pub async fn shutdown(self) -> Result<RelayExit> {
        let _ = self.stop.send(true);
        self.completion().wait().await
    }
}

impl Drop for RelayDuplex {
    fn drop(&mut self) {
        // The supervisor owns child/Scratch and continues through wait+drain.
        // Drop can request stop, but cannot synchronously attest completion.
        let _ = self.stop.send(true);
    }
}

impl AgentKey {
    /// Spawn a certificate-authenticated, host-pinned relay. Success means spawned,
    /// not authenticated or remotely admitted; protocol admission follows on stdout.
    pub async fn open_guest_relay(&self, target: &SshTarget) -> Result<RelayDuplex> {
        let scratch = Scratch::new(target)?;
        let mut child = self
            .command(target, &scratch)
            .arg(GUEST_RELAY_COMMAND)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()?;
        let stdin = child.stdin.take();
        let stdout = child.stdout.take();
        let process_id = child
            .id()
            .expect("newly spawned SSH child has a process id");
        let (stop, stop_rx) = watch::channel(false);
        let (finished, outcome) = watch::channel(None);
        let task = tokio::spawn(async move {
            let result = supervise(child, scratch, stop_rx).await;
            let _ = finished.send(Some(result.map_err(|e| e.to_string())));
        });
        Ok(RelayDuplex {
            stdin,
            stdout,
            process_id,
            stop,
            completion: RelayCompletion {
                task: Arc::new(Mutex::new(Some(task))),
                outcome,
            },
        })
    }
}

async fn supervise(
    mut child: Child,
    scratch: Scratch,
    mut stop: watch::Receiver<bool>,
) -> Result<RelayExit> {
    let mut stderr = tokio::spawn(drain_stderr(child.stderr.take().expect("stderr is piped")));
    let mut stop_requested = false;
    let status = tokio::select! {
        biased;
        _ = wait_true(&mut stop) => {
            stop_requested = true;
            // Even on a kill error, wait/reap and join the drain before reporting it.
            let killed = child.start_kill();
            let waited = child.wait().await;
            match (killed, waited) {
                (_, Ok(status)) => Ok(status),
                (Err(error), Err(_)) | (Ok(()), Err(error)) => Err(error),
            }
        }
        status = child.wait() => status,
    };
    let (kept, dropped, incomplete) =
        match tokio::time::timeout(Duration::from_secs(2), &mut stderr).await {
            Ok(Ok(result)) => result,
            Ok(Err(_)) => (Vec::new(), 0, true),
            Err(_) => {
                stderr.abort();
                let _ = stderr.await;
                (Vec::new(), 0, true)
            }
        };
    // Credentials and pinning files remain alive until both owned workers finish.
    drop(child);
    drop(scratch);
    Ok(RelayExit {
        status: status?.code(),
        stop_requested,
        stderr: kept,
        dropped,
        stderr_incomplete: incomplete,
    })
}

async fn drain_stderr(mut input: impl tokio::io::AsyncRead + Unpin) -> (Vec<u8>, usize, bool) {
    let mut kept = Vec::new();
    let mut dropped = 0_usize;
    let mut buffer = [0_u8; 8192];
    loop {
        match input.read(&mut buffer).await {
            Ok(0) => return (kept, dropped, false),
            Ok(n) => {
                let retain = n.min(RELAY_STDERR_BYTES.saturating_sub(kept.len()));
                kept.extend_from_slice(&buffer[..retain]);
                dropped = dropped.saturating_add(n - retain);
            }
            Err(_) => return (kept, dropped, true),
        }
    }
}

//! Talking to `hearth-host rpc` on a host.
//!
//! The control plane connects over SSH as the host's root with a key that
//! the host only accepts for `hearth-host rpc` (a forced command), and checks
//! the host's SSH host key against the one pinned at enrollment. One JSON
//! request goes in on stdin, one JSON response comes back.

pub mod script_collection;
pub mod script_snapshot;

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use serde_json::Value;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::Command;

use crate::registry::Host;
use crate::{Error, Result};

pub trait HostRpc: Send + Sync {
    /// Send one request; `Ok` carries the `result` of an `{"ok":true}` reply,
    /// and a host-side refusal becomes [`Error::Host`].
    fn call(&self, host: &Host, request: &Value) -> impl Future<Output = Result<Value>> + Send;

    /// A byte stream to `port` in the running guest `machine` (its name on
    /// the host), through the host's vsock relay (`hearth-host machine
    /// connect`). Transports that cannot relay say so.
    fn connect(
        &self,
        host: &Host,
        machine: &str,
        port: u16,
    ) -> impl Future<Output = Result<GuestStream>> + Send {
        let _ = (host, machine, port);
        async {
            Err(Error::Host(
                "this host transport cannot relay to guests".into(),
            ))
        }
    }
}

/// A connection into a guest: anything readable and writable.
pub trait GuestIo: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send {}
impl<T: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send> GuestIo for T {}
pub type GuestStream = Box<dyn GuestIo>;

/// `ssh host connect <machine> <port>`'s pipes as one stream; the process
/// ends with it.
struct SshStream {
    _child: tokio::process::Child,
    stdout: tokio::process::ChildStdout,
    stdin: tokio::process::ChildStdin,
}

impl tokio::io::AsyncRead for SshStream {
    fn poll_read(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &mut tokio::io::ReadBuf<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::pin::Pin::new(&mut self.stdout).poll_read(cx, buf)
    }
}

impl tokio::io::AsyncWrite for SshStream {
    fn poll_write(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        data: &[u8],
    ) -> std::task::Poll<std::io::Result<usize>> {
        std::pin::Pin::new(&mut self.stdin).poll_write(cx, data)
    }

    fn poll_flush(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::pin::Pin::new(&mut self.stdin).poll_flush(cx)
    }

    fn poll_shutdown(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::pin::Pin::new(&mut self.stdin).poll_shutdown(cx)
    }
}

/// Turn a raw `hearth-host rpc` reply into a result.
pub fn parse_reply(reply: &str) -> Result<Value> {
    let value: Value = serde_json::from_str(reply.trim())
        .map_err(|e| Error::Host(format!("unreadable reply from host: {e}")))?;
    match value.get("ok").and_then(Value::as_bool) {
        Some(true) => Ok(value.get("result").cloned().unwrap_or(Value::Null)),
        Some(false) => Err(Error::Host(
            value
                .get("error")
                .and_then(Value::as_str)
                .unwrap_or("host refused the request")
                .to_string(),
        )),
        None => Err(Error::Host("reply from host has no \"ok\" field".into())),
    }
}

/// The `authorized_keys` line to install for root on an enrolled host.
/// What the control plane asks a host's forced `rpc` for, to relay into a
/// guest (`hearth-host` reads it from `SSH_ORIGINAL_COMMAND`).
pub fn connect_command(machine: &str, port: u16) -> [String; 3] {
    ["connect".into(), machine.to_string(), port.to_string()]
}

pub fn authorized_keys_line(control_public_key: &str, hearth_host_bin: &str) -> String {
    format!(
        "restrict,command=\"{hearth_host_bin} rpc\" {}",
        control_public_key.trim()
    )
}

#[derive(Clone)]
pub struct SshHostRpc {
    /// The control plane's private key.
    pub key: PathBuf,
    /// Where per-host known_hosts files are written from the pinned keys.
    pub known_hosts_dir: PathBuf,
    /// Longest any single call may take; a start waits for the guest to boot.
    pub timeout: Duration,
}

impl SshHostRpc {
    fn known_hosts(&self, host: &Host) -> Result<PathBuf> {
        std::fs::create_dir_all(&self.known_hosts_dir)?;
        let path = self
            .known_hosts_dir
            .join(format!("{}.known_hosts", host.id));
        let pattern = if host.ssh_port == 22 {
            host.ssh_address.clone()
        } else {
            format!("[{}]:{}", host.ssh_address, host.ssh_port)
        };
        // Kept equal to the database on every call, so the pinned key is
        // always the one the registry holds. Replaced by rename, never
        // truncated in place: a concurrent `ssh` reads the old or the new
        // file, never an empty one.
        let line = format!("{pattern} {}\n", host.ssh_host_key.trim());
        if std::fs::read_to_string(&path).ok().as_deref() != Some(line.as_str()) {
            let tmp = self.known_hosts_dir.join(format!(
                ".{}.{}.tmp",
                host.id,
                uuid::Uuid::new_v4().simple()
            ));
            std::fs::write(&tmp, &line)?;
            if let Err(err) = std::fs::rename(&tmp, &path) {
                let _ = std::fs::remove_file(&tmp);
                return Err(err.into());
            }
        }
        Ok(path)
    }

    async fn prepare_known_hosts(&self, host: &Host) -> Result<PathBuf> {
        let rpc = self.clone();
        let host = host.clone();
        // Keep the write-and-rename transaction together even if its caller is cancelled.
        tokio::task::spawn_blocking(move || rpc.known_hosts(&host))
            .await
            .map_err(|error| Error::Host(format!("known-hosts preparation failed: {error}")))?
    }

    pub fn ssh_args(&self, host: &Host, known_hosts: &Path) -> Vec<String> {
        vec![
            "-i".into(),
            self.key.display().to_string(),
            "-o".into(),
            "IdentitiesOnly=yes".into(),
            "-o".into(),
            format!("UserKnownHostsFile={}", known_hosts.display()),
            "-o".into(),
            "StrictHostKeyChecking=yes".into(),
            "-o".into(),
            "BatchMode=yes".into(),
            "-o".into(),
            "ConnectTimeout=10".into(),
            "-o".into(),
            "LogLevel=ERROR".into(),
            "-p".into(),
            host.ssh_port.to_string(),
            format!("{}@{}", host.ssh_user, host.ssh_address),
        ]
    }
}

impl HostRpc for SshHostRpc {
    async fn connect(&self, host: &Host, machine: &str, port: u16) -> Result<GuestStream> {
        let known_hosts = self.prepare_known_hosts(host).await?;
        let mut child = Command::new("ssh")
            .args(self.ssh_args(host, &known_hosts))
            .args(connect_command(machine, port))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .map_err(|e| Error::Host(format!("could not run ssh: {e}")))?;
        let stdout = child.stdout.take().expect("stdout is piped");
        let stdin = child.stdin.take().expect("stdin is piped");
        Ok(Box::new(SshStream {
            _child: child,
            stdout,
            stdin,
        }))
    }

    #[tracing::instrument(
        name = "hearth.host_rpc",
        skip_all,
        fields(
            otel.name = %format!("host_rpc {}", request["op"].as_str().unwrap_or("?")),
            otel.kind = "client",
            rpc.system = "hearth-host",
            rpc.method = request["op"].as_str().unwrap_or(""),
            server.address = %host.name,
        )
    )]
    async fn call(&self, host: &Host, request: &Value) -> Result<Value> {
        let known_hosts = self.prepare_known_hosts(host).await?;
        let mut child = Command::new("ssh")
            .args(self.ssh_args(host, &known_hosts))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .map_err(|e| Error::Host(format!("could not run ssh: {e}")))?;

        let body = format!("{request}\n");
        let mut stdin = child.stdin.take().expect("stdin is piped");
        let mut stdout = child.stdout.take().expect("stdout is piped");
        let mut stderr = child.stderr.take().expect("stderr is piped");
        let exchange = async {
            stdin.write_all(body.as_bytes()).await?;
            drop(stdin);
            let mut out = String::new();
            let mut err = String::new();
            let (o, e) = tokio::join!(
                stdout.read_to_string(&mut out),
                stderr.read_to_string(&mut err)
            );
            o?;
            e?;
            let status = child.wait().await?;
            Ok::<_, std::io::Error>((status, out, err))
        };
        let (status, out, err) = tokio::time::timeout(self.timeout, exchange)
            .await
            .map_err(|_| {
                Error::Host(format!(
                    "host {} did not answer within {}s",
                    host.name,
                    self.timeout.as_secs()
                ))
            })?
            .map_err(|e| Error::Host(format!("ssh to host {}: {e}", host.name)))?;
        if out.trim().is_empty() {
            return Err(Error::Host(format!(
                "ssh to host {} failed ({status}): {}",
                host.name,
                err.trim()
            )));
        }
        parse_reply(&out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;

    fn host(key: &str) -> Host {
        Host {
            id: Uuid::nil(),
            name: "h1".into(),
            ssh_user: "root".into(),
            ssh_address: "10.0.0.5".into(),
            ssh_port: 22,
            ssh_host_key: key.into(),
            region: "local".into(),
            arch: "aarch64".into(),
        }
    }

    #[tokio::test(flavor = "current_thread")]
    async fn slow_known_hosts_read_does_not_block_other_tasks() {
        use std::io::Write;
        use std::sync::mpsc;

        let dir =
            std::env::temp_dir().join(format!("hearth-kh-latency-{}", Uuid::new_v4().simple()));
        std::fs::create_dir(&dir).unwrap();
        let path = dir.join(format!("{}.known_hosts", Uuid::nil()));
        assert!(
            std::process::Command::new("mkfifo")
                .arg(&path)
                .status()
                .unwrap()
                .success()
        );
        let (signal, wait) = mpsc::channel();
        let (ready, opened) = tokio::sync::oneshot::channel();
        let writer = std::thread::spawn(move || {
            let mut fifo = std::fs::OpenOptions::new().write(true).open(path).unwrap();
            let _ = ready.send(());
            let responsive = wait.recv_timeout(Duration::from_secs(3)).is_ok();
            fifo.write_all(b"10.0.0.5 ssh-ed25519 AAAAone\n").unwrap();
            responsive
        });
        let rpc = SshHostRpc {
            key: dir.join("key"),
            known_hosts_dir: dir.clone(),
            timeout: Duration::from_secs(1),
        };
        let task =
            tokio::spawn(
                async move { rpc.connect(&host("ssh-ed25519 AAAAone"), "guest", 22).await },
            );
        opened.await.expect("FIFO writer started");
        let _ = signal.send(());
        let result = task.await.unwrap();
        let responsive = writer.join().unwrap();
        assert!(
            responsive,
            "a slow pinned-key read blocked the runtime worker"
        );
        assert!(result.is_ok(), "SSH relay should have started");
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Calls run concurrently (several instances' worth of RPCs on one
    /// host), so the pinned key file is never seen empty or half written.
    #[test]
    fn the_pinned_key_file_is_replaced_whole_while_others_read_it() {
        let dir = std::env::temp_dir().join(format!("hearth-kh-{}", Uuid::new_v4().simple()));
        let rpc = SshHostRpc {
            key: dir.join("control_ed25519"),
            known_hosts_dir: dir.clone(),
            timeout: Duration::from_secs(1),
        };
        let path = rpc.known_hosts(&host("ssh-ed25519 AAAAone")).unwrap();
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "10.0.0.5 ssh-ed25519 AAAAone\n"
        );
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let reader = {
            let path = path.clone();
            let stop = stop.clone();
            std::thread::spawn(move || {
                let mut reads = 0u32;
                while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                    let text = std::fs::read_to_string(&path).unwrap();
                    assert!(
                        text.ends_with('\n') && text.starts_with("10.0.0.5 "),
                        "read {text:?}"
                    );
                    reads += 1;
                }
                reads
            })
        };
        for i in 0..3_000 {
            let key = if i % 2 == 0 {
                "ssh-ed25519 AAAAtwo"
            } else {
                "ssh-ed25519 AAAAone"
            };
            rpc.known_hosts(&host(key)).unwrap();
        }
        stop.store(true, std::sync::atomic::Ordering::Relaxed);
        assert!(reader.join().unwrap() > 0);
        let leftovers: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
            .collect();
        assert!(leftovers.is_empty(), "temporary files left: {leftovers:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}

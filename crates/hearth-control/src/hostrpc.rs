//! Talking to `hearth-host rpc` on a host.
//!
//! The control plane connects over SSH as the host's root with a key that
//! the host only accepts for `hearth-host rpc` (a forced command), and checks
//! the host's SSH host key against the one pinned at enrollment. One JSON
//! request goes in on stdin, one JSON response comes back.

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
pub fn authorized_keys_line(control_public_key: &str, hearth_host_bin: &str) -> String {
    format!(
        "restrict,command=\"{hearth_host_bin} rpc\" {}",
        control_public_key.trim()
    )
}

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
        // Rewritten from the database on every call, so the pinned key is
        // always the one the registry holds.
        std::fs::write(&path, format!("{pattern} {}\n", host.ssh_host_key.trim()))?;
        Ok(path)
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
    async fn call(&self, host: &Host, request: &Value) -> Result<Value> {
        let known_hosts = self.known_hosts(host)?;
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

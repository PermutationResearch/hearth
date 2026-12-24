//! SSH to machines with short-lived certificates.
//!
//! Two pieces, because ssh loads `CertificateFile` before it runs the
//! ProxyCommand:
//! - `hearth cert <machine>.<team>.hearth` asks the control plane for a
//!   five-minute certificate for this machine, writes it where the ssh config
//!   points `CertificateFile`, and pins the machine's host key from the
//!   registry under the alias. The ssh config runs it from `Match exec`, which
//!   ssh evaluates while reading its configuration, before keys are loaded.
//! - `hearth proxy <machine>.<team>.hearth` is the ProxyCommand: it relays
//!   ssh's bytes over a WebSocket through the control plane, which wakes the
//!   machine if it is stopped.
//!
//! `hearth ssh` and `hearth config ssh` both use them, so plain `ssh`, scp,
//! rsync and VS Code Remote-SSH all work the same way.

use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use futures_util::{SinkExt, StreamExt};
use rustls_platform_verifier::ConfigVerifierExt;
use serde_json::{Value, json};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;

use crate::Result;
use crate::session::{Session, config_dir, private_dir, write_private};

pub const SUFFIX: &str = ".hearth";

/// `team/machine` or `machine.team.hearth`.
pub fn parse_target(target: &str) -> Result<(String, String)> {
    if let Some(alias) = target.strip_suffix(SUFFIX) {
        if let Some((machine, team)) = alias.split_once('.')
            && !machine.is_empty()
            && !team.is_empty()
            && !team.contains('.')
        {
            return Ok((team.to_string(), machine.to_string()));
        }
    } else if let Some((team, machine)) = target.split_once('/')
        && !team.is_empty()
        && !machine.is_empty()
        && !machine.contains('/')
    {
        return Ok((team.to_string(), machine.to_string()));
    }
    Err(format!(
        "{target:?} is not <team>/<machine> or <machine>.<team>{SUFFIX}"
    ))
}

pub fn alias(team: &str, machine: &str) -> String {
    format!("{machine}.{team}{SUFFIX}")
}

struct Paths {
    key: PathBuf,
    known_hosts: PathBuf,
    certs: PathBuf,
    ssh_config: PathBuf,
}

fn paths() -> Result<Paths> {
    let dir = config_dir()?;
    Ok(Paths {
        key: dir.join("id_ed25519"),
        known_hosts: dir.join("known_hosts"),
        certs: dir.join("certs"),
        ssh_config: dir.join("ssh_config"),
    })
}

/// The key certificates are issued for. It is worthless on its own: no
/// machine trusts it without a fresh certificate.
fn ensure_key(p: &Paths) -> Result<String> {
    if !p.key.exists() {
        private_dir(p.key.parent().expect("key has a parent"))?;
        let status = Command::new("ssh-keygen")
            .args(["-q", "-t", "ed25519", "-N", "", "-C", "hearth", "-f"])
            .arg(&p.key)
            .status()
            .map_err(|e| format!("ssh-keygen: {e}"))?;
        if !status.success() {
            return Err(format!("ssh-keygen failed ({status})"));
        }
    }
    std::fs::read_to_string(p.key.with_extension("pub"))
        .map(|s| s.trim().to_string())
        .map_err(|e| e.to_string())
}

struct Identity {
    public_key: String,
    file: PathBuf,
    agent: Option<PathBuf>,
}

fn identity(p: &Paths) -> Result<Identity> {
    if let Some(key) = crate::warfare::identity()? {
        return Ok(Identity {
            public_key: key.public_key,
            file: key.public_file,
            agent: Some(key.socket),
        });
    }
    Ok(Identity {
        public_key: ensure_key(p)?,
        file: p.key.clone(),
        agent: None,
    })
}

/// Get a fresh certificate for the machine and pin its host key.
async fn refresh(team: &str, machine: &str) -> Result<Value> {
    let p = paths()?;
    let public_key = identity(&p)?.public_key;
    let session = Session::load()?;
    let issued = session
        .request(
            reqwest::Method::POST,
            &format!("/api/v1/teams/{team}/machines/{machine}/ssh-cert"),
            Some(json!({"public_key": public_key})),
        )
        .await?;
    let name = alias(team, machine);
    let cert = issued["certificate"]
        .as_str()
        .ok_or("no certificate in reply")?;
    write_private(
        &p.certs.join(format!("{name}-cert.pub")),
        &format!("{cert}\n"),
    )?;
    if let Some(host_key) = issued["host_key"].as_str() {
        pin_host_key(&p.known_hosts, &name, host_key)?;
    }
    Ok(issued)
}

fn read_or_empty(path: &Path) -> Result<String> {
    match std::fs::read_to_string(path) {
        Ok(contents) => Ok(contents),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
        Err(error) => Err(format!("read {}: {error}", path.display())),
    }
}

/// Replace the known_hosts line for `name` with the registry's key.
fn pin_host_key(file: &Path, name: &str, host_key: &str) -> Result<()> {
    let existing = read_or_empty(file)?;
    let mut lines: Vec<&str> = existing
        .lines()
        .filter(|l| l.split_whitespace().next() != Some(name))
        .collect();
    let line = format!("{name} {}", host_key.trim());
    lines.push(&line);
    write_private(file, &(lines.join("\n") + "\n"))
}

/// `Match exec` hook: fetch a certificate and pin the host key.
pub async fn cert(target: &str) -> Result<()> {
    let (team, machine) = parse_target(target)?;
    refresh(&team, &machine).await.map(|_| ())
}

/// ssh's ProxyCommand: relay ssh's bytes over a WebSocket through the
/// control plane, which checks access, starts the machine if it is stopped,
/// and keeps it from idling out while the connection is open.
pub async fn proxy(target: &str) -> Result<()> {
    let (team, machine) = parse_target(target)?;
    let session = Session::load()?;
    let socket = websocket(
        &session,
        &format!("/api/v1/teams/{team}/machines/{machine}/tunnel"),
    )
    .await?;
    let (mut ws_tx, mut ws_rx) = socket.split();
    let mut stdin = tokio::io::stdin();
    let mut stdout = tokio::io::stdout();
    let upstream = async {
        let mut buf = vec![0u8; 32 * 1024];
        loop {
            match stdin.read(&mut buf).await {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    let frame = Message::Binary(buf[..n].to_vec().into());
                    if ws_tx.send(frame).await.is_err() {
                        break;
                    }
                }
            }
        }
        let _ = ws_tx.send(Message::Close(None)).await;
    };
    let downstream = async {
        while let Some(Ok(message)) = ws_rx.next().await {
            match message {
                Message::Binary(bytes) => {
                    if stdout.write_all(&bytes).await.is_err() || stdout.flush().await.is_err() {
                        break;
                    }
                }
                Message::Close(_) => break,
                _ => {}
            }
        }
    };
    tokio::pin!(upstream, downstream);
    tokio::select! {
        _ = &mut downstream => {}
        _ = &mut upstream => downstream.await,
    }
    Ok(())
}

/// A WebSocket to the control plane at `path`, over TLS when the server is
/// https, signed in with the session. A refused upgrade becomes the server's
/// error message.
pub async fn websocket(
    session: &Session,
    path: &str,
) -> Result<tokio_tungstenite::WebSocketStream<Box<dyn Io>>> {
    let mut url = url::Url::parse(&session.server).map_err(|e| format!("server URL: {e}"))?;
    let tls = match url.scheme() {
        "https" => true,
        "http" => false,
        other => return Err(format!("unsupported server scheme {other}")),
    };
    url.set_scheme(if tls { "wss" } else { "ws" })
        .map_err(|_| "cannot build the WebSocket URL".to_string())?;
    url.set_path(path);
    let host = url.host_str().ok_or("server URL has no host")?.to_string();
    let port = url
        .port_or_known_default()
        .ok_or("server URL has no port")?;

    let mut request = url
        .as_str()
        .into_client_request()
        .map_err(|e| format!("WebSocket request: {e}"))?;
    request.headers_mut().insert(
        "Authorization",
        format!("Bearer {}", session.token)
            .parse()
            .map_err(|_| "session token is not a valid header".to_string())?,
    );

    let tcp = TcpStream::connect((host.as_str(), port))
        .await
        .map_err(|e| format!("{host}:{port}: {e}"))?;
    // ssh sends small packets and has already decided when: do not hold them
    // back until the server acknowledges the last one.
    tcp.set_nodelay(true).ok();
    let stream: Box<dyn Io> = if tls {
        crate::session::client()?; // installs the ring crypto provider
        let config =
            rustls::ClientConfig::with_platform_verifier().map_err(|e| format!("TLS: {e}"))?;
        let name = rustls::pki_types::ServerName::try_from(host.clone())
            .map_err(|e| format!("TLS name {host}: {e}"))?;
        let tls = tokio_rustls::TlsConnector::from(std::sync::Arc::new(config))
            .connect(name, tcp)
            .await
            .map_err(|e| format!("TLS to {host}: {e}"))?;
        Box::new(tls)
    } else {
        Box::new(tcp)
    };
    let (socket, _) = tokio_tungstenite::client_async(request, stream)
        .await
        .map_err(|e| match e {
            tokio_tungstenite::tungstenite::Error::Http(response) => {
                let body = response
                    .body()
                    .as_deref()
                    .map(String::from_utf8_lossy)
                    .unwrap_or_default();
                let message = serde_json::from_str::<Value>(&body)
                    .ok()
                    .and_then(|v| v["error"].as_str().map(str::to_string))
                    .unwrap_or(body.into_owned());
                format!("{}: {message}", response.status())
            }
            other => format!("WebSocket: {other}"),
        })?;
    Ok(socket)
}

/// A byte stream: plain TCP or TLS over it.
pub trait Io: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> Io for T {}

fn self_exe() -> Result<String> {
    std::env::current_exe()
        .map(|p| p.display().to_string())
        .map_err(|e| e.to_string())
}

/// `hearth ssh team/machine [-- command]`: ssh with only Hearth's settings
/// (`-F none`), so the user's own ssh config cannot interfere.
pub async fn ssh(target: &str, command: &[String]) -> Result<()> {
    let (team, machine) = parse_target(target)?;
    // Fetch once up front so errors (no access, stopped) read as errors here
    // rather than as an ssh connection failure.
    let issued = refresh(&team, &machine).await?;
    let login = issued["login"]
        .as_str()
        .ok_or("the certificate reply names no login")?
        .to_string();
    let p = paths()?;
    let name = alias(&team, &machine);
    let identity = identity(&p)?;
    let mut ssh = Command::new("ssh");
    if let Some(socket) = &identity.agent {
        ssh.arg("-o")
            .arg(format!("IdentityAgent={}", config_quote(socket)?));
    }
    let err = ssh
        .args(["-F", "none"])
        .arg("-o")
        .arg(format!(
            "ProxyCommand={} proxy %n",
            shell_quote(&self_exe()?)
        ))
        .arg("-i")
        .arg(&identity.file)
        .arg("-o")
        .arg(format!(
            "CertificateFile={}",
            p.certs.join(format!("{name}-cert.pub")).display()
        ))
        .args([
            "-o",
            "IdentitiesOnly=yes",
            "-o",
            "StrictHostKeyChecking=yes",
            "-o",
        ])
        .arg(format!("User={login}"))
        .arg("-o")
        .arg(format!("UserKnownHostsFile={}", p.known_hosts.display()))
        .arg(&name)
        .args(command)
        .exec();
    Err(format!("could not run ssh: {err}"))
}

/// Write `~/.config/hearth/ssh_config`; with `install`, also make
/// `~/.ssh/config` include it (first line, so it applies to every host).
/// Machines log you in to your own account, the same name on every machine.
pub async fn config(install: bool) -> Result<String> {
    let me = Session::load()?
        .request(reqwest::Method::GET, "/api/v1/me", None)
        .await?;
    let login = me["login"]
        .as_str()
        .filter(|l| {
            !l.is_empty()
                && l.chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
        })
        .ok_or("the server did not say your login name")?
        .to_string();
    let p = paths()?;
    let identity = identity(&p)?;
    let exe = self_exe()?;
    let exe = shell_quote(&exe);
    let text = format!(
        "# Written by `hearth config ssh`. Lets plain ssh, scp and VS Code reach\n\
         # Hearth machines as <machine>.<team>{SUFFIX}.\n\
         Host *{SUFFIX}\n    \
             User {login}\n    \
             ProxyCommand {exe} proxy %n\n    \
             IdentityFile {}\n    \
             IdentitiesOnly yes\n    \
             UserKnownHostsFile {}\n    \
             StrictHostKeyChecking yes\n\
         \n\
         # ssh evaluates this while reading its config, before it loads keys, so\n\
         # the certificate fetched here is the one this connection presents.\n\
         Match host *{SUFFIX} exec \"{exe} cert %n\"\n    \
             CertificateFile {}\n",
        config_quote(&identity.file)?,
        config_quote(&p.known_hosts)?,
        config_quote(&p.certs.join("%n-cert.pub"))?,
    );
    let text = if let Some(socket) = identity.agent {
        // Scope the socket to Hearth hosts; forwarding remains explicitly opt-in
        // in the caller's SSH settings.
        text.replacen(
            "    IdentitiesOnly yes",
            &format!(
                "    IdentityAgent {}\n    IdentitiesOnly yes",
                config_quote(&socket)?
            ),
            1,
        )
    } else {
        text
    };
    write_private(&p.ssh_config, &text)?;
    let include = format!("Include {}", config_quote(&p.ssh_config)?);
    if !install {
        return Ok(format!(
            "Wrote {}.\nAdd this as the first line of ~/.ssh/config (or rerun with --install):\n  {include}",
            p.ssh_config.display()
        ));
    }
    let home = std::env::var_os("HOME").ok_or("HOME is not set")?;
    let user_config = PathBuf::from(home).join(".ssh").join("config");
    let current = read_or_empty(&user_config)?;
    if current.lines().any(|l| l.trim() == include) {
        return Ok(format!("{} already includes it.", user_config.display()));
    }
    if !current.is_empty() {
        let backup = user_config.with_file_name("config.before-hearth");
        std::fs::copy(&user_config, &backup)
            .map_err(|e| format!("backup {}: {e}", backup.display()))?;
    }
    private_dir(user_config.parent().expect("has parent"))?;
    write_private(&user_config, &format!("{include}\n\n{current}"))?;
    Ok(format!(
        "Wrote {} and added it to the top of {}.",
        p.ssh_config.display(),
        user_config.display()
    ))
}

/// Quote for ssh_config / sh: ProxyCommand is run by the user's shell.
fn shell_quote(s: &str) -> String {
    if s.bytes()
        .all(|b| b.is_ascii_alphanumeric() || b"/._-".contains(&b))
    {
        s.to_string()
    } else {
        format!("'{}'", s.replace('\'', r"'\''"))
    }
}

/// SSH parses option values separately from shell command arguments.
fn config_quote(path: &Path) -> Result<String> {
    let text = path.to_str().ok_or("SSH path is not UTF-8")?;
    if text.chars().any(char::is_control) {
        return Err("SSH paths cannot contain control characters".into());
    }
    Ok(format!(
        "\"{}\"",
        text.replace('\\', "\\\\").replace('"', "\\\"")
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn targets_parse_both_ways_and_reject_the_rest() {
        assert_eq!(
            parse_target("acme/dev").unwrap(),
            ("acme".into(), "dev".into())
        );
        assert_eq!(
            parse_target("dev.acme.hearth").unwrap(),
            ("acme".into(), "dev".into())
        );
        for bad in [
            "dev",
            "acme/",
            "/dev",
            "a/b/c",
            "dev.hearth",
            "x.y.z.hearth",
            ".acme.hearth",
        ] {
            assert!(parse_target(bad).is_err(), "{bad} should be refused");
        }
        assert_eq!(alias("acme", "dev"), "dev.acme.hearth");
    }

    #[test]
    fn shell_quoting_survives_spaces_and_quotes() {
        assert_eq!(
            shell_quote("/usr/local/bin/hearth"),
            "/usr/local/bin/hearth"
        );
        assert_eq!(
            shell_quote("/Apps/My Tools/hearth"),
            "'/Apps/My Tools/hearth'"
        );
        assert_eq!(shell_quote("/a'b"), r"'/a'\''b'");
    }
}

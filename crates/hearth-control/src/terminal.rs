//! The browser terminal: an interactive login on a machine, as the person,
//! relayed by the control plane over a WebSocket.
//!
//! It goes the way `hearth ssh` goes: plain OpenSSH to the machine's sshd,
//! with a key pair made for this session alone and a five-minute certificate
//! for the person's principal on that machine, recorded like every other
//! certificate. The machine's host key is pinned. `ssh` runs on a
//! pseudo-terminal of its own, so the browser's window size reaches the
//! shell. Nothing new runs in the guest.

use std::io;
use std::net::SocketAddr;
use std::os::fd::OwnedFd;
use std::path::{Path, PathBuf};
use std::process::Stdio;

use rustix::fs::{Mode, OFlags};
use rustix::pty::OpenptFlags;
use rustix::termios::Winsize;
use tokio::process::{Child, Command};

use crate::{Error, Result};

/// Concurrent terminals one control-plane process serves.
pub const MAX_SESSIONS: usize = 64;

/// Columns and rows a client may ask for.
pub fn clamp_size(cols: u16, rows: u16) -> (u16, u16) {
    (cols.clamp(10, 500), rows.clamp(2, 300))
}

/// The master side of a pseudo-terminal. Its blocking reads and writes run
/// on two threads of its own, joined to async code by bounded channels, so a
/// slow browser slows the shell instead of filling memory.
pub struct Pty {
    control: std::fs::File,
    input: tokio::sync::mpsc::Sender<Vec<u8>>,
    output: tokio::sync::Mutex<tokio::sync::mpsc::Receiver<Vec<u8>>>,
}

impl Pty {
    /// A new pseudo-terminal of `cols` x `rows`; returns it and its slave.
    pub fn open(cols: u16, rows: u16) -> io::Result<(Pty, OwnedFd)> {
        #[cfg(target_os = "macos")]
        let master = {
            // Apple's posix_openpt rejects O_CLOEXEC; set it before cloning the fd.
            let master = rustix::pty::openpt(OpenptFlags::RDWR | OpenptFlags::NOCTTY)?;
            rustix::io::fcntl_setfd(&master, rustix::io::FdFlags::CLOEXEC)?;
            master
        };
        #[cfg(not(target_os = "macos"))]
        let master =
            rustix::pty::openpt(OpenptFlags::RDWR | OpenptFlags::NOCTTY | OpenptFlags::CLOEXEC)?;
        rustix::pty::grantpt(&master)?;
        rustix::pty::unlockpt(&master)?;
        let name = rustix::pty::ptsname(&master, Vec::new())?;
        let slave = rustix::fs::open(
            name.as_c_str(),
            OFlags::RDWR | OFlags::NOCTTY | OFlags::CLOEXEC,
            Mode::empty(),
        )?;
        let control = std::fs::File::from(master);
        let mut reader = control.try_clone()?;
        let mut writer = control.try_clone()?;
        let (input, mut to_write) = tokio::sync::mpsc::channel::<Vec<u8>>(64);
        let (read, output) = tokio::sync::mpsc::channel::<Vec<u8>>(64);
        std::thread::Builder::new()
            .name("hearth-term-read".into())
            .spawn(move || {
                use std::io::Read;
                let mut buf = vec![0u8; 16 * 1024];
                // Linux reports a closed slave as EIO: the session is over.
                while let Ok(n) = reader.read(&mut buf) {
                    if n == 0 || read.blocking_send(buf[..n].to_vec()).is_err() {
                        break;
                    }
                }
            })?;
        std::thread::Builder::new()
            .name("hearth-term-write".into())
            .spawn(move || {
                use std::io::Write;
                while let Some(chunk) = to_write.blocking_recv() {
                    if writer.write_all(&chunk).is_err() {
                        break;
                    }
                }
            })?;
        let pty = Pty {
            control,
            input,
            output: tokio::sync::Mutex::new(output),
        };
        pty.resize(cols, rows)?;
        Ok((pty, slave))
    }

    /// Tell the terminal its new size; the kernel signals the session.
    pub fn resize(&self, cols: u16, rows: u16) -> io::Result<()> {
        let (cols, rows) = clamp_size(cols, rows);
        rustix::termios::tcsetwinsize(
            &self.control,
            Winsize {
                ws_row: rows,
                ws_col: cols,
                ws_xpixel: 0,
                ws_ypixel: 0,
            },
        )?;
        Ok(())
    }

    /// The next output; `None` once the session has ended.
    pub async fn read(&self) -> Option<Vec<u8>> {
        self.output.lock().await.recv().await
    }

    pub async fn write_all(&self, data: &[u8]) -> io::Result<()> {
        self.input
            .send(data.to_vec())
            .await
            .map_err(|_| io::Error::new(io::ErrorKind::BrokenPipe, "the session has ended"))
    }
}

/// Where to log in, and with which certificate.
#[derive(Clone, Debug)]
pub struct Target {
    pub addr: SocketAddr,
    pub user: String,
    /// The guest's host key, `type base64 [comment]`, pinned.
    pub host_key: String,
}

/// A key pair for one session, in its own 0700 directory, removed with it.
pub struct SessionKey {
    dir: PathBuf,
    pub public_key: String,
}

impl SessionKey {
    pub async fn generate() -> Result<SessionKey> {
        let dir =
            std::env::temp_dir().join(format!("hearth-term-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir(&dir)?;
        // Removed on any failure below, as on success when the session ends.
        let mut key = SessionKey {
            dir,
            public_key: String::new(),
        };
        std::fs::set_permissions(
            &key.dir,
            std::os::unix::fs::PermissionsExt::from_mode(0o700),
        )?;
        let status = Command::new("ssh-keygen")
            .args([
                "-q",
                "-t",
                "ed25519",
                "-N",
                "",
                "-C",
                "hearth-terminal",
                "-f",
            ])
            .arg(key.key())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .status()
            .await?;
        if !status.success() {
            return Err(Error::Internal(format!(
                "ssh-keygen could not make a session key ({status})"
            )));
        }
        key.public_key = tokio::fs::read_to_string(key.key().with_extension("pub"))
            .await?
            .trim()
            .to_string();
        Ok(key)
    }

    fn key(&self) -> PathBuf {
        self.dir.join("key")
    }
}

impl Drop for SessionKey {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// An interactive login running on its own pseudo-terminal.
pub struct Session {
    pub pty: Pty,
    pub child: Child,
    _key: SessionKey,
}

impl Session {
    /// Log in to `target` with `key` and its `certificate`, on a terminal of
    /// `cols` x `rows`.
    pub async fn spawn(
        target: &Target,
        key: SessionKey,
        certificate: &str,
        cols: u16,
        rows: u16,
    ) -> Result<Session> {
        let cert = key.dir.join("key-cert.pub");
        tokio::fs::write(&cert, format!("{}\n", certificate.trim())).await?;
        let known_hosts = key.dir.join("known_hosts");
        let host = if target.addr.port() == 22 {
            target.addr.ip().to_string()
        } else {
            format!("[{}]:{}", target.addr.ip(), target.addr.port())
        };
        tokio::fs::write(&known_hosts, format!("{host} {}\n", target.host_key.trim())).await?;
        let (pty, slave) = Pty::open(cols, rows)?;
        let mut command = Command::new("setsid");
        // `--ctty`: the new session's controlling terminal is the pty, so a
        // resize reaches ssh, which forwards it.
        command
            .args(["--ctty", "--", "ssh", "-tt", "-F", "/dev/null", "-i"])
            .arg(key.key())
            .arg("-o")
            .arg(format!("CertificateFile={}", cert.display()))
            .arg("-o")
            .arg(format!("UserKnownHostsFile={}", known_hosts.display()))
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
                "ServerAliveInterval=30",
                "-o",
                "LogLevel=ERROR",
                "-p",
            ])
            .arg(target.addr.port().to_string())
            .arg(format!("{}@{}", target.user, target.addr.ip()))
            .env_clear()
            .env(
                "PATH",
                std::env::var_os("PATH").unwrap_or_else(|| "/usr/bin:/bin".into()),
            )
            .env("HOME", &key.dir)
            .env("TERM", "xterm-256color")
            .env("LANG", "C.UTF-8")
            .stdin(Stdio::from(slave.try_clone()?))
            .stdout(Stdio::from(slave.try_clone()?))
            .stderr(Stdio::from(slave))
            .kill_on_drop(true);
        let child = command.spawn()?;
        Ok(Session {
            pty,
            child,
            _key: key,
        })
    }

    /// End the login, wait for it.
    pub async fn close(mut self) {
        let _ = self.child.start_kill();
        let _ = self.child.wait().await;
    }
}

/// Run one command as `target`'s user, the way a terminal logs in (its own
/// key, a short certificate, the host key pinned), without a terminal. `argv`
/// is quoted for the remote shell. Fails past `timeout`.
pub async fn run(
    target: &Target,
    key: SessionKey,
    certificate: &str,
    argv: &[&str],
    timeout: std::time::Duration,
) -> Result<std::process::Output> {
    let cert = key.dir.join("key-cert.pub");
    std::fs::write(&cert, format!("{}\n", certificate.trim()))?;
    let known_hosts = key.dir.join("known_hosts");
    let host = if target.addr.port() == 22 {
        target.addr.ip().to_string()
    } else {
        format!("[{}]:{}", target.addr.ip(), target.addr.port())
    };
    std::fs::write(&known_hosts, format!("{host} {}\n", target.host_key.trim()))?;
    let remote: Vec<String> = argv.iter().map(|a| shell_quote(a)).collect();
    let mut command = Command::new("ssh");
    command
        .args(["-T", "-F", "/dev/null", "-i"])
        .arg(key.key())
        .arg("-o")
        .arg(format!("CertificateFile={}", cert.display()))
        .arg("-o")
        .arg(format!("UserKnownHostsFile={}", known_hosts.display()))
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
            "LogLevel=ERROR",
            "-p",
        ])
        .arg(target.addr.port().to_string())
        .arg(format!("{}@{}", target.user, target.addr.ip()))
        .arg("--")
        .arg(remote.join(" "))
        .env_clear()
        .env(
            "PATH",
            std::env::var_os("PATH").unwrap_or_else(|| "/usr/bin:/bin".into()),
        )
        .env("HOME", &key.dir)
        .stdin(Stdio::null())
        .kill_on_drop(true);
    let output = tokio::time::timeout(timeout, command.output())
        .await
        .map_err(|_| {
            Error::Host(format!(
                "{} did not answer within {}s",
                target.addr,
                timeout.as_secs()
            ))
        })??;
    drop(key);
    Ok(output)
}

/// A byte stream to `127.0.0.1:<port>` inside the machine: `ssh -W` as
/// `target`'s user, the way a terminal logs in (its own key, a short
/// certificate, the host key pinned). The forwarding is a channel of that
/// login, so the guest's login shell never runs. Its stdin and stdout are the
/// stream; it ends when either side closes, or when the [`Forward`] drops.
pub fn forward(target: &Target, key: SessionKey, certificate: &str, port: u16) -> Result<Forward> {
    let mut command = ssh_to(target, &key, certificate)?;
    command
        .arg("-W")
        .arg(format!("127.0.0.1:{port}"))
        .arg("-p")
        .arg(target.addr.port().to_string())
        .arg(format!("{}@{}", target.user, target.addr.ip()));
    spawn_stream(command, key)
}

/// One command on the machine as `target`'s person, its stdin and stdout the
/// stream (no terminal): the same identity and pinning as [`forward`]. The
/// command goes through the machine's login dispatcher like any other.
pub fn exec(target: &Target, key: SessionKey, certificate: &str, remote: &str) -> Result<Forward> {
    let mut command = ssh_to(target, &key, certificate)?;
    command
        .arg("-p")
        .arg(target.addr.port().to_string())
        .arg(format!("{}@{}", target.user, target.addr.ip()))
        .arg("--")
        .arg(remote);
    spawn_stream(command, key)
}

/// `ssh` with `key`'s certificate and `target`'s pinned host key, and
/// nothing else from the control plane's environment.
fn ssh_to(target: &Target, key: &SessionKey, certificate: &str) -> Result<Command> {
    let cert = key.dir.join("key-cert.pub");
    std::fs::write(&cert, format!("{}\n", certificate.trim()))?;
    let known_hosts = key.dir.join("known_hosts");
    let host = if target.addr.port() == 22 {
        target.addr.ip().to_string()
    } else {
        format!("[{}]:{}", target.addr.ip(), target.addr.port())
    };
    std::fs::write(&known_hosts, format!("{host} {}\n", target.host_key.trim()))?;
    let mut command = Command::new("ssh");
    command
        .args(["-T", "-F", "/dev/null", "-i"])
        .arg(key.key())
        .arg("-o")
        .arg(format!("CertificateFile={}", cert.display()))
        .arg("-o")
        .arg(format!("UserKnownHostsFile={}", known_hosts.display()))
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
            "ServerAliveCountMax=3",
            "-o",
            "LogLevel=ERROR",
        ])
        .env_clear()
        .env(
            "PATH",
            std::env::var_os("PATH").unwrap_or_else(|| "/usr/bin:/bin".into()),
        )
        .env("HOME", &key.dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    Ok(command)
}

fn spawn_stream(mut command: Command, key: SessionKey) -> Result<Forward> {
    let mut child = command.spawn()?;
    let stdin = child.stdin.take().expect("stdin is piped");
    let stdout = child.stdout.take().expect("stdout is piped");
    Ok(Forward {
        stream: tokio::io::join(stdout, stdin),
        process: ForwardProcess { child, _key: key },
    })
}

/// An `ssh -W` forwarding ([`forward`]): the stream, and the process that
/// carries it.
pub struct Forward {
    pub stream: tokio::io::Join<tokio::process::ChildStdout, tokio::process::ChildStdin>,
    pub process: ForwardProcess,
}

/// The `ssh` behind a [`Forward`] and its key. Dropping it kills `ssh` and
/// removes the key; [`ForwardProcess::close`] also waits for `ssh` to end.
pub struct ForwardProcess {
    child: Child,
    _key: SessionKey,
}

impl ForwardProcess {
    pub async fn close(mut self) {
        let _ = self.child.start_kill();
        let _ = self.child.wait().await;
    }
}

/// `s` as one word for a POSIX shell.
pub fn shell_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

/// The session directory, for tests.
pub fn session_dirs(root: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(root)
        .map(|entries| {
            entries
                .filter_map(|e| e.ok())
                .map(|e| e.path())
                .filter(|p| {
                    p.file_name()
                        .is_some_and(|n| n.to_string_lossy().starts_with("hearth-term-"))
                })
                .collect()
        })
        .unwrap_or_default()
}

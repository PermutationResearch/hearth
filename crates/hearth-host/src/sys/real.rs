use std::fs::{self, File};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use super::{Output, Sys};
use crate::{Error, Result, bail};

#[derive(Clone, Copy, Debug, Default)]
pub struct RealSys;

impl RealSys {
    /// Launch with serial output discarded. The caller owns an awaitable child;
    /// Host transfers its PID into the durable lifecycle record instead.
    /// The legacy log path is deliberately not opened in jailed mode.
    /// Environment/resource validation is performed by Host before this seam.
    pub fn spawn_jailed_owned(
        &self,
        launch: &crate::jail::JailedLaunch,
        legacy_log: &Path,
    ) -> Result<std::process::Child> {
        super::jail::spawn_owned(launch, legacy_log)
    }
}

impl Sys for RealSys {
    fn boot_id(&self) -> Result<String> {
        let id = fs::read_to_string("/proc/sys/kernel/random/boot_id")?;
        let id = id.trim();
        if id.len() != 36 || !id.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-') {
            bail!("invalid host boot identity");
        }
        Ok(id.into())
    }

    fn validate_filesystem(
        &self,
        config: Option<&crate::filesystem::FilesystemConfig>,
    ) -> Result<()> {
        super::filesystem::validate(config.ok_or_else(|| {
            crate::Error::msg("isolated filesystem backend unconfigured; no host-mount fallback")
        })?)
    }

    fn reconcile_filesystem(
        &self,
        config: Option<&crate::filesystem::FilesystemConfig>,
        request: &crate::filesystem::Request,
        workspace: &Path,
        _fixture_root: &Path,
    ) -> Result<crate::filesystem::Reply> {
        super::filesystem::execute(
            config.ok_or_else(|| crate::Error::msg("isolated filesystem backend unconfigured"))?,
            request,
            workspace,
        )
    }

    fn run(&self, program: &str, args: &[&str]) -> Result<Output> {
        let out = Command::new(program)
            .args(args)
            .stdin(Stdio::null())
            .output()
            .map_err(|e| Error::msg(format!("could not run {program}: {e}")))?;
        Ok(Output {
            code: out.status.code().unwrap_or(-1),
            stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
        })
    }

    fn spawn_firecracker(
        &self,
        bin: &Path,
        api_socket: &Path,
        config: &Path,
        log: &Path,
    ) -> Result<u32> {
        let stdout = File::create(log)?;
        let stderr = stdout.try_clone()?;
        let child = Command::new(bin)
            .arg("--api-sock")
            .arg(api_socket)
            .arg("--config-file")
            .arg(config)
            .stdin(Stdio::null())
            .stdout(stdout)
            .stderr(stderr)
            // Own process group: the VM must outlive this CLI and its terminal.
            .process_group(0)
            .spawn()
            .map_err(|e| Error::msg(format!("could not start {}: {e}", bin.display())))?;
        Ok(child.id())
    }

    fn validate_jailer(&self, config: &crate::jail::JailConfig, firecracker: &Path) -> Result<()> {
        super::jail::validate(self, config, firecracker)
    }
    fn jail_quiescent(
        &self,
        config: &crate::jail::JailConfig,
        firecracker: &Path,
        id: &str,
    ) -> Result<()> {
        super::jail::quiescent(config, firecracker, id)
    }
    fn stage_block_device(&self, source: &Path, target: &Path, uid: u32, gid: u32) -> Result<()> {
        super::jail::stage_device(self, source, target, uid, gid)
    }
    fn cleanup_jail_cgroup(&self, config: &crate::jail::JailConfig, id: &str) -> Result<()> {
        super::jail::cleanup_cgroup(config, id)
    }
    fn spawn_jailed(&self, launch: &crate::jail::JailedLaunch, log: &Path) -> Result<u32> {
        Ok(self.spawn_jailed_owned(launch, log)?.id())
    }

    fn process_usage(&self, pid: u32) -> Result<super::ProcessUsage> {
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat"))?;
        let status = std::fs::read_to_string(format!("/proc/{pid}/status"))?;
        super::parse_process_usage(&stat, &status)
    }

    fn process_alive(&self, pid: u32, marker: &str) -> bool {
        // A zombie or a recycled pid has an empty or different command line.
        match std::fs::read(format!("/proc/{pid}/cmdline")) {
            Ok(raw) => raw.split(|b| *b == 0).any(|arg| arg == marker.as_bytes()),
            Err(_) => false,
        }
    }

    fn matching_processes(&self, marker: &str) -> Result<Vec<u32>> {
        let mut matches = Vec::new();
        for entry in std::fs::read_dir("/proc")? {
            let entry = entry?;
            let Some(pid) = entry
                .file_name()
                .to_str()
                .and_then(|s| s.parse::<u32>().ok())
            else {
                continue;
            };
            match std::fs::read(entry.path().join("cmdline")) {
                Ok(raw) if raw.split(|b| *b == 0).any(|arg| arg == marker.as_bytes()) => {
                    matches.push(pid)
                }
                Ok(_) => {}
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
                Err(err) => return Err(err.into()),
            }
        }
        Ok(matches)
    }

    fn run_bounded(&self, program: &str, args: &[&str], timeout: Duration) -> Result<Output> {
        let deadline = Instant::now() + timeout;
        let mut child = Command::new(program)
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?;
        loop {
            if let Some(status) = child.try_wait()? {
                return Ok(Output {
                    code: status.code().unwrap_or(-1),
                    ..Output::default()
                });
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                let _ = child.kill();
                // Reap the bounded SSH process before releasing the host lock.
                child.wait()?;
                bail!("{program} exceeded its overall command deadline");
            }
            std::thread::sleep(remaining.min(Duration::from_millis(10)));
        }
    }

    fn send_ctrl_alt_del(&self, api_socket: &Path, timeout: Duration) -> Result<()> {
        const BODY: &str = r#"{"action_type":"SendCtrlAltDel"}"#;
        let deadline = Instant::now() + timeout;
        let left = || {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                bail!("no time left for SendCtrlAltDel");
            }
            Ok(left)
        };
        let mut stream = crate::vsock::open(api_socket)
            .map_err(|e| Error::msg(format!("{}: {e}", api_socket.display())))?;
        stream.set_write_timeout(Some(left()?))?;
        write!(
            stream,
            "PUT /actions HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\n\
             Content-Length: {}\r\nConnection: close\r\n\r\n{BODY}",
            BODY.len()
        )?;
        // Firecracker answers an accepted action with 204 No Content.
        stream.set_read_timeout(Some(left()?))?;
        let mut status = String::new();
        BufReader::new(stream.take(256)).read_line(&mut status)?;
        match status.split_whitespace().nth(1) {
            Some("204") => Ok(()),
            _ => bail!("Firecracker refused SendCtrlAltDel: {}", status.trim()),
        }
    }

    fn wait_for_path(&self, path: &Path, timeout: Duration) -> Result<()> {
        let deadline = Instant::now() + timeout;
        while !path.exists() {
            if Instant::now() >= deadline {
                bail!(
                    "{} did not appear within {}s",
                    path.display(),
                    timeout.as_secs()
                );
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        Ok(())
    }

    fn wait_for_tcp(&self, addr: SocketAddr, timeout: Duration) -> Result<()> {
        let deadline = Instant::now() + timeout;
        loop {
            if TcpStream::connect_timeout(&addr, Duration::from_secs(1)).is_ok() {
                return Ok(());
            }
            if Instant::now() >= deadline {
                bail!(
                    "{addr} did not accept connections within {}s",
                    timeout.as_secs()
                );
            }
            std::thread::sleep(Duration::from_millis(500));
        }
    }

    fn sleep(&self, duration: Duration) {
        std::thread::sleep(duration);
    }

    fn random_hex(&self, bytes: usize) -> Result<String> {
        let mut buf = vec![0u8; bytes];
        File::open("/dev/urandom")?.read_exact(&mut buf)?;
        Ok(buf.iter().map(|b| format!("{b:02x}")).collect())
    }

    fn chown(&self, path: &Path, uid: u32, gid: u32) -> Result<()> {
        Ok(std::os::unix::fs::lchown(path, Some(uid), Some(gid))?)
    }
}

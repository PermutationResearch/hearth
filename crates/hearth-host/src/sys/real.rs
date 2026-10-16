use std::fs::File;
use std::io::Read;
use std::net::{SocketAddr, TcpStream};
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use super::{Output, Sys};
use crate::{Error, Result, bail};

#[derive(Clone, Copy, Debug, Default)]
pub struct RealSys;

impl Sys for RealSys {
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

    fn process_alive(&self, pid: u32, marker: &str) -> bool {
        // A zombie or a recycled pid has an empty or different command line.
        match std::fs::read(format!("/proc/{pid}/cmdline")) {
            Ok(raw) => String::from_utf8_lossy(&raw).contains(marker),
            Err(_) => false,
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
}

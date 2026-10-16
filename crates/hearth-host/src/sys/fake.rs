use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::fs;
use std::net::SocketAddr;
use std::path::Path;
use std::time::Duration;

use super::{Output, Sys};
use crate::{Result, bail};

/// A scripted stand-in for the host. Commands are recorded as single
/// space-joined strings in [`FakeSys::calls`].
#[derive(Default)]
pub struct FakeSys {
    calls: RefCell<Vec<String>>,
    alive: RefCell<HashMap<u32, bool>>,
    next_pid: Cell<u32>,
    counter: Cell<u32>,
    failures: RefCell<Vec<(String, String, u32)>>,
    outputs: RefCell<HashMap<String, String>>,
    guest_ignores_poweroff: Cell<bool>,
    boot_fails: Cell<bool>,
}

impl FakeSys {
    pub fn new() -> Self {
        let fake = FakeSys::default();
        fake.next_pid.set(1000);
        fake
    }

    pub fn calls(&self) -> Vec<String> {
        self.calls.borrow().clone()
    }

    pub fn clear_calls(&self) {
        self.calls.borrow_mut().clear();
    }

    /// The next `times` commands starting with `prefix` exit 1 with `stderr`.
    pub fn fail_next(&self, prefix: &str, stderr: &str, times: u32) {
        self.failures
            .borrow_mut()
            .push((prefix.to_string(), stderr.to_string(), times));
    }

    /// Commands starting with `prefix` print `stdout`.
    pub fn set_output(&self, prefix: &str, stdout: &str) {
        self.outputs
            .borrow_mut()
            .insert(prefix.to_string(), stdout.to_string());
    }

    pub fn set_guest_ignores_poweroff(&self, ignores: bool) {
        self.guest_ignores_poweroff.set(ignores);
    }

    pub fn set_boot_fails(&self, fails: bool) {
        self.boot_fails.set(fails);
    }

    /// Simulate the VMM dying on its own.
    pub fn kill_process(&self, pid: u32) {
        self.alive.borrow_mut().insert(pid, false);
    }

    fn next_id(&self) -> u32 {
        let n = self.counter.get() + 1;
        self.counter.set(n);
        n
    }

    fn running_pids(&self) -> Vec<u32> {
        self.alive
            .borrow()
            .iter()
            .filter(|(_, alive)| **alive)
            .map(|(pid, _)| *pid)
            .collect()
    }

    fn simulate(&self, program: &str, args: &[&str]) -> Result<()> {
        match program {
            "ssh-keygen" if args.first() == Some(&"-A") => {
                let prefix = arg_after(args, "-f").expect("ssh-keygen -A needs -f");
                let dir = Path::new(prefix).join("etc/ssh");
                fs::create_dir_all(&dir)?;
                let n = self.next_id();
                fs::write(
                    dir.join("ssh_host_ed25519_key.pub"),
                    format!("ssh-ed25519 AAAAfakehostkey{n} root@fake\n"),
                )?;
            }
            "ssh-keygen" => {
                let path = arg_after(args, "-f").expect("ssh-keygen needs -f");
                fs::write(path, "fake private key\n")?;
                fs::write(
                    format!("{path}.pub"),
                    "ssh-ed25519 AAAAfakeoperator hearth\n",
                )?;
            }
            "ssh" if args.contains(&"poweroff") && !self.guest_ignores_poweroff.get() => {
                for pid in self.running_pids() {
                    self.alive.borrow_mut().insert(pid, false);
                }
            }
            "kill" => {
                let pid: u32 = args
                    .last()
                    .and_then(|p| p.parse().ok())
                    .expect("kill needs a pid");
                self.alive.borrow_mut().insert(pid, false);
            }
            _ => {}
        }
        Ok(())
    }
}

fn arg_after<'a>(args: &[&'a str], flag: &str) -> Option<&'a str> {
    args.iter()
        .position(|a| *a == flag)
        .and_then(|i| args.get(i + 1))
        .copied()
}

impl Sys for FakeSys {
    fn run(&self, program: &str, args: &[&str]) -> Result<Output> {
        let line = std::iter::once(program)
            .chain(args.iter().copied())
            .collect::<Vec<_>>()
            .join(" ");
        self.calls.borrow_mut().push(line.clone());

        let mut failures = self.failures.borrow_mut();
        if let Some(slot) = failures
            .iter_mut()
            .find(|(prefix, _, times)| *times > 0 && line.starts_with(prefix.as_str()))
        {
            slot.2 -= 1;
            return Ok(Output {
                code: 1,
                stdout: String::new(),
                stderr: slot.1.clone(),
            });
        }
        drop(failures);

        self.simulate(program, args)?;
        let stdout = self
            .outputs
            .borrow()
            .iter()
            .find(|(prefix, _)| line.starts_with(prefix.as_str()))
            .map(|(_, out)| out.clone())
            .unwrap_or_default();
        Ok(Output {
            code: 0,
            stdout,
            stderr: String::new(),
        })
    }

    fn spawn_firecracker(
        &self,
        _bin: &Path,
        _api: &Path,
        config: &Path,
        _log: &Path,
    ) -> Result<u32> {
        let pid = self.next_pid.get() + 1;
        self.next_pid.set(pid);
        self.calls
            .borrow_mut()
            .push(format!("spawn firecracker {}", config.display()));
        self.alive.borrow_mut().insert(pid, true);
        Ok(pid)
    }

    fn process_alive(&self, pid: u32, _marker: &str) -> bool {
        self.alive.borrow().get(&pid).copied().unwrap_or(false)
    }

    fn wait_for_path(&self, _path: &Path, _timeout: Duration) -> Result<()> {
        Ok(())
    }

    fn wait_for_tcp(&self, addr: SocketAddr, _timeout: Duration) -> Result<()> {
        if self.boot_fails.get() {
            bail!("{addr} did not accept connections");
        }
        Ok(())
    }

    fn sleep(&self, _duration: Duration) {}

    fn random_hex(&self, bytes: usize) -> Result<String> {
        Ok(format!("{:0width$x}", self.next_id(), width = bytes * 2))
    }
}

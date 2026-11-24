use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::net::SocketAddr;
use std::path::Path;
use std::time::Duration;

use super::{Output, Sys};
use crate::firecracker::GuestShutdown;
use crate::{Result, bail};

/// A scripted stand-in for the host. Commands are recorded as single
/// space-joined strings in [`FakeSys::calls`].
#[derive(Default)]
pub struct FakeSys {
    calls: RefCell<Vec<String>>,
    alive: RefCell<HashMap<u32, bool>>,
    markers: RefCell<HashMap<u32, String>>,
    volumes: RefCell<HashMap<String, u64>>,
    taps: RefCell<HashSet<String>>,
    filters: RefCell<HashSet<String>>,
    next_pid: Cell<u32>,
    counter: Cell<u32>,
    failures: RefCell<Vec<(String, String, u32)>>,
    outputs: RefCell<HashMap<String, String>>,
    guest_ignores_shutdown: Cell<bool>,
    vmm_exits_only_on: Cell<Option<GuestShutdown>>,
    boot_fails: Cell<bool>,
    boot_epoch: Cell<u32>,
    /// ZFS user properties (`zfs create -o module:name=value`) by dataset.
    properties: RefCell<HashMap<String, HashMap<String, String>>>,
    /// Snapshots (`dataset@name`) and their user properties, in creation order.
    snapshots: RefCell<Vec<(String, HashMap<String, String>)>>,
    snapshots_taken: Cell<u32>,
    /// The snapshot each clone (`zfs clone`) was made from, by volume.
    origins: RefCell<HashMap<String, String>>,
    system: RefCell<Option<String>>,
    crash_at: RefCell<Option<String>>,
    usage: RefCell<HashMap<u32, super::ProcessUsage>>,
}

impl FakeSys {
    /// Simulate a host reboot for explicit incomplete-helper recovery tests.
    pub fn simulate_reboot(&self) {
        self.boot_epoch.set(self.boot_epoch.get() + 1);
    }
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

    /// What `process_usage` reports for `pid`.
    pub fn set_process_usage(&self, pid: u32, usage: super::ProcessUsage) {
        self.usage.borrow_mut().insert(pid, usage);
    }

    /// Commands starting with `prefix` print `stdout`.
    pub fn set_output(&self, prefix: &str, stdout: &str) {
        self.outputs
            .borrow_mut()
            .insert(prefix.to_string(), stdout.to_string());
    }

    /// The guest ignores every shutdown request, so its VMM runs until killed.
    pub fn set_guest_ignores_shutdown(&self, ignores: bool) {
        self.guest_ignores_shutdown.set(ignores);
    }

    /// Only `request` ends the VMM, as on real Firecracker: a guest poweroff
    /// on aarch64, a ctrl-alt-del on x86_64 ([`GuestShutdown`]). By default
    /// either request ends it.
    pub fn set_vmm_exits_only_on(&self, request: GuestShutdown) {
        self.vmm_exits_only_on.set(Some(request));
    }

    fn vmm_exits_on(&self, request: GuestShutdown) -> bool {
        !self.guest_ignores_shutdown.get()
            && self
                .vmm_exits_only_on
                .get()
                .is_none_or(|only| only == request)
    }

    pub fn set_boot_fails(&self, fails: bool) {
        self.boot_fails.set(fails);
    }

    /// The system the fake host boots guests for (default `x86_64-linux`).
    pub fn set_system(&self, system: &str) {
        *self.system.borrow_mut() = Some(system.into());
    }

    /// The next time `step` is reached, panic, as if the process died there:
    /// nothing after it runs, including any cleanup.
    pub fn crash_at(&self, step: &str) {
        *self.crash_at.borrow_mut() = Some(step.into());
    }

    /// Whether `dataset` exists (as a volume this fake created).
    pub fn has_volume(&self, dataset: &str) -> bool {
        self.volumes.borrow().contains_key(dataset)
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
                fs::write(
                    path,
                    "-----BEGIN OPENSSH PRIVATE KEY-----\nQUFBQUFB\n-----END OPENSSH PRIVATE KEY-----\n",
                )?;
                let n = self.next_id();
                fs::write(
                    format!("{path}.pub"),
                    format!("ssh-ed25519 AAAAFakeGeneratedTestKeyMaterial{n} hearth\n"),
                )?;
            }
            "ssh" if args.contains(&"poweroff") && self.vmm_exits_on(GuestShutdown::Poweroff) => {
                for pid in self.running_pids() {
                    self.alive.borrow_mut().insert(pid, false);
                }
            }
            "firecracker-action" if self.vmm_exits_on(GuestShutdown::CtrlAltDel) => {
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
    fn boot_id(&self) -> Result<String> {
        Ok(format!("fixture-boot-{}", self.boot_epoch.get()))
    }

    fn process_usage(&self, pid: u32) -> Result<super::ProcessUsage> {
        self.usage
            .borrow()
            .get(&pid)
            .copied()
            .ok_or_else(|| crate::Error::msg(format!("no process {pid}")))
    }

    fn validate_filesystem(
        &self,
        _config: Option<&crate::filesystem::FilesystemConfig>,
    ) -> Result<()> {
        Ok(())
    }

    fn reconcile_filesystem(
        &self,
        _config: Option<&crate::filesystem::FilesystemConfig>,
        request: &crate::filesystem::Request,
        _workspace: &Path,
        fixture_root: &Path,
    ) -> Result<crate::filesystem::Reply> {
        use crate::filesystem::{Operation, Reply};
        request.validate()?;
        let dev = request
            .device
            .to_str()
            .ok_or_else(|| crate::Error::msg("invalid fixture device"))?;
        let out = self.run("guestfs", &[request.action(), dev])?;
        if !out.success() {
            bail!("filesystem helper failed: {}", out.stderr.trim());
        }
        let reply = match &request.operation {
            Operation::Grow {} | Operation::ImportSquashfs { .. } => Reply::Done,
            operation => {
                fs::create_dir_all(fixture_root)?;
                crate::filesystem::worker::apply(fixture_root, operation, &|p, u, g| {
                    self.chown(p, u, g)
                })?
            }
        };
        let out = self.run("guestfs", &["complete", dev])?;
        if !out.success() {
            bail!("filesystem helper completion failed: {}", out.stderr.trim());
        }
        Ok(reply)
    }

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

        if program == "zfs" {
            let dataset = *args.last().unwrap_or(&"");
            match args.first().copied() {
                Some("create") => {
                    if let Some(size) = arg_after(args, "-V") {
                        let gib: u64 = size.trim_end_matches('G').parse().unwrap();
                        self.volumes.borrow_mut().insert(dataset.into(), gib << 30);
                    }
                    let mut properties = HashMap::new();
                    for pair in args.windows(2).filter(|pair| pair[0] == "-o") {
                        if let Some((key, value)) = pair[1].split_once('=') {
                            properties.insert(key.to_string(), value.to_string());
                        }
                    }
                    self.properties
                        .borrow_mut()
                        .insert(dataset.into(), properties);
                }
                Some("destroy") => {
                    let gone = |name: &String| {
                        name == dataset
                            || name.starts_with(&format!("{dataset}/"))
                            || name.starts_with(&format!("{dataset}@"))
                    };
                    // A clone needs its origin snapshot: zfs refuses to
                    // destroy that snapshot, or its volume, while it exists.
                    let mut dependents: Vec<String> = self
                        .origins
                        .borrow()
                        .iter()
                        .filter(|(clone, origin)| !gone(clone) && gone(origin))
                        .map(|(clone, _)| clone.clone())
                        .collect();
                    if !dependents.is_empty() {
                        dependents.sort();
                        let kind = if dataset.contains('@') {
                            "snapshot"
                        } else {
                            "volume"
                        };
                        return Ok(Output {
                            code: 1,
                            stdout: String::new(),
                            stderr: format!(
                                "cannot destroy '{dataset}': {kind} has dependent clones\nuse '-R' to destroy the following datasets:\n{}",
                                dependents.join("\n")
                            ),
                        });
                    }
                    self.volumes.borrow_mut().retain(|name, _| !gone(name));
                    self.properties.borrow_mut().retain(|name, _| !gone(name));
                    self.snapshots.borrow_mut().retain(|(name, _)| !gone(name));
                    self.origins.borrow_mut().retain(|name, _| !gone(name));
                }
                Some("snapshot") => {
                    let mut snapshots = self.snapshots.borrow_mut();
                    if snapshots.iter().any(|(name, _)| name == dataset) {
                        return Ok(Output {
                            code: 1,
                            stdout: String::new(),
                            stderr: format!(
                                "cannot create snapshot '{dataset}': dataset already exists"
                            ),
                        });
                    }
                    let mut properties: HashMap<String, String> = args
                        .windows(2)
                        .filter(|pair| pair[0] == "-o")
                        .filter_map(|pair| pair[1].split_once('='))
                        .map(|(key, value)| (key.to_string(), value.to_string()))
                        .collect();
                    // guid and createtxg follow creation order and stay with
                    // the snapshot; volsize is the volume's when it was taken.
                    let taken = self.snapshots_taken.get() + 1;
                    self.snapshots_taken.set(taken);
                    let origin = dataset.split('@').next().unwrap_or_default();
                    let volsize = self
                        .volumes
                        .borrow()
                        .get(origin)
                        .copied()
                        .unwrap_or(2 << 30);
                    properties.insert("guid".into(), (1_000_000 + taken).to_string());
                    properties.insert("createtxg".into(), (10 + taken).to_string());
                    properties.insert("volsize".into(), volsize.to_string());
                    snapshots.push((dataset.into(), properties));
                }
                // `zfs rollback -r`: every newer snapshot of the dataset goes.
                Some("rollback") => {
                    let mut snapshots = self.snapshots.borrow_mut();
                    let Some(index) = snapshots.iter().position(|(name, _)| name == dataset) else {
                        return Ok(Output {
                            code: 1,
                            stdout: String::new(),
                            stderr: format!("cannot open '{dataset}': dataset does not exist"),
                        });
                    };
                    let prefix = format!("{}@", dataset.split('@').next().unwrap_or_default());
                    let mut position = 0;
                    snapshots.retain(|(name, _)| {
                        position += 1;
                        position <= index + 1 || !name.starts_with(&prefix)
                    });
                }
                // A snapshot's properties, as `zfs get -Hp -o property,value`
                // prints them, or their values alone with `-o value`.
                Some("get") if dataset.contains('@') => {
                    let snapshots = self.snapshots.borrow();
                    let Some(index) = snapshots.iter().position(|(name, _)| name == dataset) else {
                        return Ok(Output {
                            code: 1,
                            stdout: String::new(),
                            stderr: format!("cannot open '{dataset}': dataset does not exist"),
                        });
                    };
                    let user = &snapshots[index].1;
                    let values_only = arg_after(args, "-o") == Some("value");
                    let stdout = args[args.len() - 2]
                        .split(',')
                        .map(|property| {
                            let value = match property {
                                "creation" => "1793150000".to_string(),
                                other => user.get(other).cloned().unwrap_or_else(|| "-".into()),
                            };
                            if values_only {
                                format!("{value}\n")
                            } else {
                                format!("{property}\t{value}\n")
                            }
                        })
                        .collect();
                    return Ok(Output {
                        code: 0,
                        stdout,
                        stderr: String::new(),
                    });
                }
                // A user property (`module:name`) of a volume: its value, `-`
                // when unset, or the error zfs gives for a missing dataset.
                Some("get") if args.iter().any(|a| a.contains(':')) => {
                    let property = args[args.len() - 2];
                    if !self.volumes.borrow().contains_key(dataset) {
                        return Ok(Output {
                            code: 1,
                            stdout: String::new(),
                            stderr: format!("cannot open '{dataset}': dataset does not exist"),
                        });
                    }
                    let value = self
                        .properties
                        .borrow()
                        .get(dataset)
                        .and_then(|p| p.get(property).cloned())
                        .unwrap_or_else(|| "-".into());
                    return Ok(Output {
                        code: 0,
                        stdout: format!("{value}\n"),
                        stderr: String::new(),
                    });
                }
                Some("clone") => {
                    // `zfs clone [-o property=value]... snapshot volume`.
                    let snapshot = args[args.len() - 2];
                    let origin = snapshot.split('@').next().unwrap();
                    let size = self
                        .volumes
                        .borrow()
                        .get(origin)
                        .copied()
                        .unwrap_or(2 << 30);
                    self.volumes.borrow_mut().insert(dataset.into(), size);
                    self.origins
                        .borrow_mut()
                        .insert(dataset.into(), snapshot.into());
                    let mut properties = HashMap::new();
                    for pair in args.windows(2).filter(|pair| pair[0] == "-o") {
                        if let Some((key, value)) = pair[1].split_once('=') {
                            properties.insert(key.to_string(), value.to_string());
                        }
                    }
                    self.properties
                        .borrow_mut()
                        .insert(dataset.into(), properties);
                }
                // `zfs promote`: the clone takes over its origin's snapshots
                // up to the one it was made from, and the origin becomes its
                // clone. guids, createtxg and properties stay with each.
                Some("promote") => {
                    let origin = self.origins.borrow().get(dataset).cloned();
                    let Some(origin) = origin else {
                        return Ok(Output {
                            code: 1,
                            stdout: String::new(),
                            stderr: format!("cannot promote '{dataset}': not a cloned filesystem"),
                        });
                    };
                    let parent = origin.split('@').next().unwrap_or_default().to_string();
                    let prefix = format!("{parent}@");
                    let mut moved = Vec::new();
                    {
                        let mut snapshots = self.snapshots.borrow_mut();
                        let upto = snapshots
                            .iter()
                            .position(|(name, _)| *name == origin)
                            .unwrap_or(0);
                        for (index, (name, _)) in snapshots.iter_mut().enumerate() {
                            if index <= upto && name.starts_with(&prefix) {
                                let renamed = format!("{dataset}@{}", &name[prefix.len()..]);
                                moved.push((name.clone(), renamed.clone()));
                                *name = renamed;
                            }
                        }
                    }
                    let mut origins = self.origins.borrow_mut();
                    let inherited = origins.remove(&parent);
                    origins.remove(dataset);
                    for value in origins.values_mut() {
                        if let Some((_, to)) = moved.iter().find(|(from, _)| from == value) {
                            *value = to.clone();
                        }
                    }
                    if let Some(inherited) = inherited {
                        origins.insert(dataset.into(), inherited);
                    }
                    if let Some((_, to)) = moved.iter().find(|(from, _)| *from == origin) {
                        origins.insert(parent, to.clone());
                    }
                }
                // `zfs rename` of a volume: its snapshots and its place as an
                // origin go with it.
                Some("rename") => {
                    let (from, to) = (args[1], args[2]);
                    let size = self.volumes.borrow_mut().remove(from);
                    let Some(size) = size else {
                        return Ok(Output {
                            code: 1,
                            stdout: String::new(),
                            stderr: format!("cannot open '{from}': dataset does not exist"),
                        });
                    };
                    self.volumes.borrow_mut().insert(to.into(), size);
                    let properties = self.properties.borrow_mut().remove(from);
                    if let Some(properties) = properties {
                        self.properties.borrow_mut().insert(to.into(), properties);
                    }
                    let prefix = format!("{from}@");
                    let rename = |name: &str| match name.strip_prefix(&prefix) {
                        Some(snapshot) => format!("{to}@{snapshot}"),
                        None => name.to_string(),
                    };
                    for (name, _) in self.snapshots.borrow_mut().iter_mut() {
                        *name = rename(name);
                    }
                    let mut origins = self.origins.borrow_mut();
                    if let Some(origin) = origins.remove(from) {
                        origins.insert(to.into(), origin);
                    }
                    for value in origins.values_mut() {
                        *value = rename(value);
                    }
                }
                // Native volume properties, by name, as `zfs get -H -o value`
                // prints them; ZFS's defaults for a volume that never set one.
                Some("get")
                    if args[args.len() - 2]
                        .split(',')
                        .all(|p| matches!(p, "volmode" | "compression")) =>
                {
                    let properties = self.properties.borrow();
                    let set = properties.get(dataset);
                    let stdout = args[args.len() - 2]
                        .split(',')
                        .map(|property| {
                            let default = if property == "volmode" {
                                "default"
                            } else {
                                "off"
                            };
                            let value = set
                                .and_then(|p| p.get(property))
                                .map_or(default, String::as_str);
                            format!("{value}\n")
                        })
                        .collect();
                    return Ok(Output {
                        code: 0,
                        stdout,
                        stderr: String::new(),
                    });
                }
                Some("set") if !args[1].starts_with("volsize=") => {
                    let mut properties = self.properties.borrow_mut();
                    let entry = properties.entry(dataset.into()).or_default();
                    for pair in &args[1..args.len() - 1] {
                        if let Some((key, value)) = pair.split_once('=') {
                            entry.insert(key.to_string(), value.to_string());
                        }
                    }
                }
                Some("set") if args[1].starts_with("volsize=") => {
                    let gib: u64 = args[1]
                        .trim_start_matches("volsize=")
                        .trim_end_matches('G')
                        .parse()
                        .unwrap();
                    self.volumes.borrow_mut().insert(dataset.into(), gib << 30);
                }
                _ => {}
            }
        }
        let mut network_output = None;
        if program == "ip" {
            if args.starts_with(&["tuntap", "add", "dev"]) {
                self.taps.borrow_mut().insert(args[3].to_string());
            } else if args.starts_with(&["link", "del"]) {
                self.taps.borrow_mut().remove(args[2]);
            } else if args == ["-j", "link", "show"] {
                network_output = Some(serde_json::to_string(
                    &self
                        .taps
                        .borrow()
                        .iter()
                        .map(|tap| serde_json::json!({"ifname":tap}))
                        .collect::<Vec<_>>(),
                )?);
            }
        }
        if program == "nft" {
            if args.first() == Some(&"-f") {
                let batch = fs::read_to_string(args[1])?;
                for line in batch.lines() {
                    if let Some(name) = line.strip_prefix("add table inet ") {
                        self.filters.borrow_mut().insert(name.into());
                    }
                }
            } else if args.starts_with(&["delete", "table", "inet"]) {
                self.filters.borrow_mut().remove(args[3]);
            } else if args == ["-j", "list", "tables"] {
                network_output = Some(serde_json::json!({"nftables":self.filters.borrow().iter().map(|name|serde_json::json!({"table":{"family":"inet","name":name}})).collect::<Vec<_>>()}).to_string());
            }
        }
        self.simulate(program, args)?;
        let stdout = self
            .outputs
            .borrow()
            .iter()
            .find(|(prefix, _)| line.starts_with(prefix.as_str()))
            .map(|(_, out)| out.clone())
            .unwrap_or_default();
        let stdout = if stdout.is_empty()
            && let Some(output) = network_output
        {
            output
        } else if stdout.is_empty()
            && program == "zfs"
            && args.starts_with(&["list", "-H", "-o", "name", "-r"])
        {
            let pool = args.last().unwrap();
            let prefix = format!("{pool}/");
            let mut datasets: Vec<_> = self
                .volumes
                .borrow()
                .keys()
                .chain(self.properties.borrow().keys())
                .filter(|name| name.as_str() == *pool || name.starts_with(&prefix))
                .cloned()
                .collect();
            datasets.push((*pool).to_string());
            datasets.sort();
            datasets.dedup();
            format!("{}\n", datasets.join("\n"))
        } else if stdout.is_empty()
            && program == "zfs"
            && args.first() == Some(&"list")
            && args.contains(&"snapshot,bookmark")
        {
            // A dataset's own snapshots, oldest first (`-d 1 -s createtxg`).
            let prefix = format!("{}@", args.last().unwrap());
            self.snapshots
                .borrow()
                .iter()
                .filter(|(name, _)| name.starts_with(&prefix))
                .map(|(name, _)| format!("{name}\n"))
                .collect()
        } else if stdout.is_empty()
            && program == "zfs"
            && args == ["list", "-H", "-t", "volume", "-o", "name,origin"]
        {
            // Every volume and the snapshot it was cloned from, or `-`.
            let origins = self.origins.borrow();
            let mut volumes: Vec<String> = self
                .volumes
                .borrow()
                .keys()
                .map(|name| {
                    let origin = origins.get(name).map(String::as_str).unwrap_or("-");
                    format!("{name}\t{origin}\n")
                })
                .collect();
            volumes.sort();
            volumes.concat()
        } else if stdout.is_empty()
            && program == "zfs"
            && args.len() == 8
            && args[..7] == ["list", "-H", "-o", "name", "-t", "volume", "-r"]
        {
            // The volumes under a dataset; zfs fails when it is missing.
            let root = args[7];
            let prefix = format!("{root}/");
            let mut volumes: Vec<String> = self
                .volumes
                .borrow()
                .keys()
                .filter(|name| name.starts_with(&prefix))
                .map(|name| format!("{name}\n"))
                .collect();
            if volumes.is_empty() && !self.properties.borrow().contains_key(root) {
                return Ok(Output {
                    code: 1,
                    stdout: String::new(),
                    stderr: format!("cannot open '{root}': dataset does not exist"),
                });
            }
            volumes.sort();
            volumes.concat()
        } else if stdout.is_empty()
            && program == "zfs"
            && args.len() == 7
            && args[..6] == ["list", "-H", "-o", "name", "-t", "volume"]
        {
            // One volume, or the error zfs gives when it is missing.
            if !self.volumes.borrow().contains_key(args[6]) {
                return Ok(Output {
                    code: 1,
                    stdout: String::new(),
                    stderr: format!("cannot open '{}': dataset does not exist", args[6]),
                });
            }
            format!("{}\n", args[6])
        } else if stdout.is_empty()
            && program == "zfs"
            && args.first() == Some(&"get")
            && args.contains(&"volsize")
        {
            self.volumes
                .borrow()
                .get(*args.last().unwrap())
                .copied()
                .unwrap_or(2 << 30)
                .to_string()
        } else {
            stdout
        };
        Ok(Output {
            code: 0,
            stdout,
            stderr: String::new(),
        })
    }

    fn spawn_firecracker(
        &self,
        _bin: &Path,
        api: &Path,
        config: &Path,
        _log: &Path,
    ) -> Result<u32> {
        let pid = self.next_pid.get() + 1;
        self.next_pid.set(pid);
        self.calls
            .borrow_mut()
            .push(format!("spawn firecracker {}", config.display()));
        self.alive.borrow_mut().insert(pid, true);
        self.markers
            .borrow_mut()
            .insert(pid, api.display().to_string());
        Ok(pid)
    }

    fn validate_jailer(&self, config: &crate::jail::JailConfig, _firecracker: &Path) -> Result<()> {
        let out = self.run("jail-validate", &[config.base.to_str().unwrap()])?;
        if !out.success() {
            bail!("jailer validation failed: {}", out.stderr.trim());
        }
        Ok(())
    }
    fn jail_quiescent(
        &self,
        _config: &crate::jail::JailConfig,
        _firecracker: &Path,
        id: &str,
    ) -> Result<()> {
        let out = self.run("jail-quiescent", &[id])?;
        if !out.success() {
            bail!(
                "jail process/mount reconciliation failed: {}",
                out.stderr.trim()
            );
        }
        Ok(())
    }
    fn stage_block_device(&self, _source: &Path, target: &Path, uid: u32, gid: u32) -> Result<()> {
        let out = self.run("jail-device", &[target.to_str().unwrap()])?;
        if !out.success() {
            bail!("jailed device staging failed: {}", out.stderr.trim());
        }
        fs::write(target, b"block device fixture")?;
        self.chown(target, uid, gid)
    }
    fn cleanup_jail_cgroup(&self, _config: &crate::jail::JailConfig, id: &str) -> Result<()> {
        let out = self.run("jail-cgroup-remove", &[id])?;
        if !out.success() {
            bail!("jail cgroup cleanup failed: {}", out.stderr.trim());
        }
        Ok(())
    }
    fn spawn_jailed(&self, launch: &crate::jail::JailedLaunch, _log: &Path) -> Result<u32> {
        let out = self.run(
            "jailer",
            &launch.argv().iter().map(String::as_str).collect::<Vec<_>>(),
        )?;
        if !out.success() {
            bail!("jailed launch failed: {}", out.stderr.trim());
        }
        let pid = self.next_pid.get() + 1;
        self.next_pid.set(pid);
        self.alive.borrow_mut().insert(pid, true);
        self.markers
            .borrow_mut()
            .insert(pid, launch.api_socket.display().to_string());
        Ok(pid)
    }

    fn process_alive(&self, pid: u32, marker: &str) -> bool {
        self.alive.borrow().get(&pid).copied().unwrap_or(false)
            && self.markers.borrow().get(&pid).is_some_and(|m| m == marker)
    }

    fn matching_processes(&self, marker: &str) -> Result<Vec<u32>> {
        Ok(self
            .running_pids()
            .into_iter()
            .filter(|pid| self.process_alive(*pid, marker))
            .collect())
    }

    fn run_bounded(&self, program: &str, args: &[&str], _timeout: Duration) -> Result<Output> {
        self.run(program, args)
    }

    /// Recorded as `firecracker-action SendCtrlAltDel <socket>`.
    fn send_ctrl_alt_del(&self, api_socket: &Path, _timeout: Duration) -> Result<()> {
        let socket = api_socket.display().to_string();
        let out = self.run("firecracker-action", &["SendCtrlAltDel", &socket])?;
        if !out.success() {
            bail!("Firecracker refused SendCtrlAltDel: {}", out.stderr.trim());
        }
        Ok(())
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

    /// Recorded, not performed: tests run without root.
    fn chown(&self, path: &Path, uid: u32, gid: u32) -> Result<()> {
        self.calls
            .borrow_mut()
            .push(format!("chown {uid}:{gid} {}", path.display()));
        Ok(())
    }

    fn system(&self) -> String {
        self.system
            .borrow()
            .clone()
            .unwrap_or_else(|| "x86_64-linux".into())
    }

    fn checkpoint(&self, step: &str) {
        let crash = self.crash_at.borrow().as_deref() == Some(step);
        if crash {
            self.crash_at.replace(None);
            panic!("simulated crash at {step}");
        }
    }
}

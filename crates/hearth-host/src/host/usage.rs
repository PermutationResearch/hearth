//! What each machine uses now, as `{"op":"usage"}` reports it: CPU time and
//! resident memory of its VMM process, and the space written to its volume.
//! Counters, not rates: the control plane keeps the previous sample and
//! divides, so the host keeps nothing between calls. The report also carries
//! the pool's free space, from which the control plane tells an agent how
//! full its host is (docs/plans/machine-aware-tools.md).

use std::collections::HashMap;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::Serialize;

use super::Host;
use crate::Result;
use crate::model::Power;
use crate::sys::Sys;

#[derive(Debug, Serialize, PartialEq, Eq)]
pub struct UsageReport {
    /// The build this host runs ([`crate::BUILD`]).
    pub build: &'static str,
    /// When the host read these, in milliseconds since the epoch: the clock
    /// rates are computed against.
    pub sampled_at_ms: u64,
    /// The pool's `available`, in bytes. `None` when the host has no
    /// machines (it asks ZFS nothing then) or the figure could not be read:
    /// a usage report never fails for it.
    pub pool_available_bytes: Option<u64>,
    pub machines: Vec<MachineUsage>,
}

#[derive(Debug, Serialize, PartialEq, Eq)]
pub struct MachineUsage {
    pub name: String,
    pub running: bool,
    /// The VMM's CPU time, user and system, in nanoseconds; with when the
    /// process started, so a restart is never read as a fall. `None` when the
    /// machine is stopped or its process could not be read.
    pub cpu_ns: Option<u64>,
    pub started: Option<String>,
    pub rss_bytes: Option<u64>,
    /// Bytes written to the machine's volume (`zfs used`).
    pub disk_used_bytes: Option<u64>,
}

impl<S: Sys> Host<S> {
    pub fn usage(&self) -> Result<UsageReport> {
        let machines = self.list()?;
        let (used, pool_available_bytes) = if machines.is_empty() {
            (HashMap::new(), None)
        } else {
            (self.volume_space()?, self.pool_available())
        };
        let sampled_at_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or_default();
        let machines = machines
            .into_iter()
            .map(|m| {
                let process = match m.power {
                    // The pid the host found holding this machine's API
                    // socket; read only while it still does.
                    Power::Running { pid }
                        if self.sys.process_alive(pid, &self.marker(&m.name)) =>
                    {
                        self.sys.process_usage(pid).ok()
                    }
                    _ => None,
                };
                MachineUsage {
                    running: m.is_running(),
                    cpu_ns: process.map(|p| p.cpu_ns),
                    started: process.map(|p| p.started_ticks.to_string()),
                    rss_bytes: process.map(|p| p.rss_bytes),
                    disk_used_bytes: used.get(&self.machine_dataset(&m.name)).copied(),
                    name: m.name,
                }
            })
            .collect();
        Ok(UsageReport {
            build: crate::BUILD,
            sampled_at_ms,
            pool_available_bytes,
            machines,
        })
    }

    /// The pool's `available`, or `None` when `zfs get` fails or prints
    /// something else.
    fn pool_available(&self) -> Option<u64> {
        let out = self
            .sh(
                "zfs",
                &[
                    "get",
                    "-H",
                    "-p",
                    "-o",
                    "value",
                    "available",
                    &self.cfg.pool,
                ],
            )
            .ok()?;
        out.trim().parse().ok()
    }

    /// `used` of every machine volume, by dataset, in one `zfs get`.
    fn volume_space(&self) -> Result<HashMap<String, u64>> {
        let parent = format!("{}/machines", self.cfg.pool);
        let out = self.sh(
            "zfs",
            &[
                "get",
                "-H",
                "-p",
                "-t",
                "volume",
                "-o",
                "name,value",
                "-r",
                "used",
                &parent,
            ],
        )?;
        Ok(parse_volume_space(&out))
    }
}

/// `name<TAB>bytes` lines, as `zfs get -H -p -o name,value` prints them. A
/// line that does not parse is skipped: that volume shows no figure.
pub fn parse_volume_space(out: &str) -> HashMap<String, u64> {
    out.lines()
        .filter_map(|line| {
            let (name, value) = line.split_once('\t')?;
            Some((name.to_string(), value.trim().parse().ok()?))
        })
        .collect()
}

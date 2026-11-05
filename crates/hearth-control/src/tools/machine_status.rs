//! `machine_status` (docs/plans/machine-aware-tools.md, slice 1): what the
//! agent's machine has left. The guest's space, inodes, memory and load come
//! from a fixed command the control plane owns ([`PROBE`]), run pinned like a
//! read-only `bash`. The machine's size, its volume's written space, the
//! team's quota headroom and the host pool come from Hearth's records
//! ([`Facts`]). The host pool is shown only as a level ([`PoolLevel`]): a host
//! is shared between teams, and bytes would tell one team what the others use.

use std::time::Duration;

use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::watch;

use super::{Class, MachineCommand, Replay, Spec};
use crate::placement::{Amount, Quota};
use crate::sshexec::{SshTarget, pinned_group_script};

pub const NAME: &str = "machine_status";

/// How long the guest command may take.
const PROBE_TIMEOUT: Duration = Duration::from_secs(30);

/// A pool figure older than this shows as no recent figure.
pub const POOL_STALE_SECS: i64 = 30 * 60;

/// The phrases in a `bash` result that make the control plane append the
/// status to it (choice 3): the guest is out of space, over a quota, or its
/// disk failed underneath it.
const DISK_TROUBLE: [&str; 3] = [
    "No space left on device",
    "Disk quota exceeded",
    "Input/output error",
];

/// The guest command: the filesystems holding the working directory and
/// `/` (space, then inodes), memory available, CPU count and load. Its
/// sections are separated by [`SECTION`] lines. The model never changes it.
pub const PROBE: &str = "df -Pk -- . /; echo '@@'; df -Pi -- . /; echo '@@'; \
     grep '^MemAvailable:' /proc/meminfo; echo '@@'; nproc; echo '@@'; cat /proc/loadavg";

const SECTION: &str = "@@";

pub fn spec() -> Spec {
    Spec {
        name: NAME.into(),
        description: "What this machine has left: free space and free inodes on the filesystems holding the working directory and /, memory available, CPUs and load, the machine's size and how much its disk volume holds, the team's quota headroom, and how full the host is (ok, low or critical). The first line says what is low, if anything. Call it with no arguments, before a large build or download, or when a command fails with an I/O or space error. The host level does not see a full disk underneath the host itself: a guest can get I/O errors while the host still shows ok.".into(),
        parameters: json!({
            "type": "object",
            "properties": {},
            "additionalProperties": false
        }),
        class: Class::Inside,
        changes: false,
        machine: true,
        replay: Replay::Safe,
    }
}

/// When the status calls something low (`[tools.machine_status]`,
/// operator-owned; choice 2).
#[derive(Clone, Copy, Debug, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Thresholds {
    /// A guest filesystem with less free space than this is low...
    pub guest_free_gib: f64,
    /// ...and so is one with less than this share free.
    pub guest_free_percent: f64,
    /// A guest filesystem with less than this share of its inodes free is low.
    pub inodes_free_percent: f64,
    /// The host pool is `low` below this share free...
    pub pool_low_percent: f64,
    /// ...and `critical` below this one.
    pub pool_critical_percent: f64,
}

impl Default for Thresholds {
    fn default() -> Self {
        Self {
            guest_free_gib: 2.0,
            guest_free_percent: 10.0,
            inodes_free_percent: 5.0,
            pool_low_percent: 10.0,
            pool_critical_percent: 3.0,
        }
    }
}

impl Thresholds {
    pub fn validate(&self) -> crate::Result<()> {
        let percents = [
            ("guest_free_percent", self.guest_free_percent),
            ("inodes_free_percent", self.inodes_free_percent),
            ("pool_low_percent", self.pool_low_percent),
            ("pool_critical_percent", self.pool_critical_percent),
        ];
        for (name, value) in percents {
            if !(0.0..=100.0).contains(&value) {
                return Err(crate::Error::Invalid(format!(
                    "tools.machine_status.{name} must be from 0 to 100, not {value}"
                )));
            }
        }
        if !(self.guest_free_gib >= 0.0 && self.guest_free_gib.is_finite()) {
            return Err(crate::Error::Invalid(format!(
                "tools.machine_status.guest_free_gib must be 0 or more, not {}",
                self.guest_free_gib
            )));
        }
        if self.pool_critical_percent > self.pool_low_percent {
            return Err(crate::Error::Invalid(
                "tools.machine_status.pool_critical_percent must not exceed pool_low_percent"
                    .into(),
            ));
        }
        Ok(())
    }
}

/// How full the host pool is. Never carries bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PoolLevel {
    Ok,
    Low,
    Critical,
    /// No recent figure, or the host's size is not known.
    Unknown,
}

impl PoolLevel {
    /// The level from the pool's free bytes, the host's pool size in GiB, and
    /// how old the free figure is.
    pub fn of(
        available_bytes: Option<i64>,
        total_gib: Option<i64>,
        age_secs: Option<i64>,
        t: &Thresholds,
    ) -> Self {
        let (Some(available), Some(total), Some(age)) = (available_bytes, total_gib, age_secs)
        else {
            return PoolLevel::Unknown;
        };
        if total <= 0 || age > POOL_STALE_SECS {
            return PoolLevel::Unknown;
        }
        let percent = available as f64 * 100.0 / (total as f64 * GIB);
        if percent < t.pool_critical_percent {
            PoolLevel::Critical
        } else if percent < t.pool_low_percent {
            PoolLevel::Low
        } else {
            PoolLevel::Ok
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            PoolLevel::Ok => "ok",
            PoolLevel::Low => "low",
            PoolLevel::Critical => "critical",
            PoolLevel::Unknown => "unknown (no recent figure)",
        }
    }
}

/// What Hearth's records say about the machine, its team and its host.
#[derive(Clone, Debug, PartialEq)]
pub struct Facts {
    pub vcpus: i32,
    pub mem_mib: i32,
    pub disk_gib: Option<i32>,
    /// The volume's `used` from the latest usage sample, with its age.
    pub volume_used_bytes: Option<i64>,
    pub sample_age_secs: Option<i64>,
    pub quota: Quota,
    pub held: Amount,
    pub pool: PoolLevel,
}

/// One guest filesystem, as `df -P` printed it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Filesystem {
    pub mount: String,
    pub size_bytes: u64,
    pub used_bytes: u64,
    pub free_bytes: u64,
    /// `None` when the filesystem reports no inode count (btrfs, for one).
    pub inodes_total: Option<u64>,
    pub inodes_free: Option<u64>,
    pub holds_workdir: bool,
    pub holds_root: bool,
}

/// What the guest command found.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Guest {
    pub filesystems: Vec<Filesystem>,
    pub mem_available_bytes: Option<u64>,
    pub cpus: Option<u32>,
    pub load1: Option<f64>,
}

/// Run [`PROBE`] in `workdir`, pinned to the system's programs. `Err` says
/// why the guest's figures could not be read.
pub async fn probe(
    key: &dyn MachineCommand,
    target: &SshTarget,
    workdir: &str,
    cancel: &mut watch::Receiver<bool>,
) -> Result<Guest, String> {
    let marker = format!("hearth-status-{}", uuid::Uuid::new_v4().simple());
    let script = pinned_group_script(workdir, PROBE, &marker);
    let output = key
        .run(target, &script, None, PROBE_TIMEOUT, cancel)
        .await
        .map_err(|e| e.to_string())?;
    if output.cancelled {
        return Err("cancelled".into());
    }
    if output.timed_out {
        return Err(format!(
            "the guest command did not finish in {} s",
            PROBE_TIMEOUT.as_secs()
        ));
    }
    let guest = parse(&String::from_utf8_lossy(&output.stdout));
    if guest.filesystems.is_empty() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!(
            "the guest's df printed nothing usable{}",
            if stderr.trim().is_empty() {
                String::new()
            } else {
                format!(": {}", super::cut(stderr.trim(), 300))
            }
        ));
    }
    Ok(guest)
}

/// Read [`PROBE`]'s output. Lines that do not parse are skipped: a figure
/// that cannot be read is shown as missing, never as zero.
pub fn parse(out: &str) -> Guest {
    // A section may be empty (no `MemAvailable` line), so sections end at
    // each line that is only the separator.
    let mut sections = vec![String::new()];
    for line in out.lines() {
        if line == SECTION {
            sections.push(String::new());
        } else if let Some(section) = sections.last_mut() {
            section.push_str(line);
            section.push('\n');
        }
    }
    let section = |i: usize| sections.get(i).map(String::as_str).unwrap_or_default();
    let (space, inodes, meminfo, nproc, loadavg) =
        (section(0), section(1), section(2), section(3), section(4));

    // `df -- . /` prints the working directory's line first, then /'s.
    let space_rows = df_rows(space);
    let inode_rows = df_rows(inodes);
    let mut filesystems: Vec<Filesystem> = Vec::new();
    for (index, row) in space_rows.iter().enumerate() {
        let (Some(size), Some(used), Some(free)) = (row.n1, row.n2, row.n3) else {
            continue;
        };
        let holds_workdir = index == 0;
        let holds_root = index == 1 || row.mount == "/";
        if let Some(same) = filesystems.iter_mut().find(|f| f.mount == row.mount) {
            same.holds_workdir |= holds_workdir;
            same.holds_root |= holds_root;
            continue;
        }
        let inode = inode_rows.iter().find(|r| r.mount == row.mount);
        let inodes_total = inode.and_then(|r| r.n1).filter(|n| *n > 0);
        filesystems.push(Filesystem {
            mount: row.mount.clone(),
            size_bytes: size.saturating_mul(1024),
            used_bytes: used.saturating_mul(1024),
            free_bytes: free.saturating_mul(1024),
            inodes_total,
            inodes_free: inodes_total.and(inode.and_then(|r| r.n3)),
            holds_workdir,
            holds_root,
        });
    }
    let mem_available_bytes = meminfo.lines().find_map(|line| {
        let rest = line.strip_prefix("MemAvailable:")?;
        let kib: u64 = rest.trim().strip_suffix("kB")?.trim().parse().ok()?;
        Some(kib.saturating_mul(1024))
    });
    Guest {
        filesystems,
        mem_available_bytes,
        cpus: nproc.trim().parse().ok(),
        load1: loadavg
            .split_whitespace()
            .next()
            .and_then(|l| l.parse().ok()),
    }
}

/// A `df -P` row: the three numbers after the size column's header
/// (`1024-blocks Used Available` or `Inodes IUsed IFree`) and the mount.
struct DfRow {
    n1: Option<u64>,
    n2: Option<u64>,
    n3: Option<u64>,
    mount: String,
}

fn df_rows(section: &str) -> Vec<DfRow> {
    section
        .lines()
        .filter(|line| !line.starts_with("Filesystem"))
        .filter_map(|line| {
            let fields: Vec<&str> = line.split_whitespace().collect();
            // filesystem, three numbers, a percentage, then the mount, which
            // may hold spaces.
            if fields.len() < 6 || !fields[4].ends_with('%') && fields[4] != "-" {
                return None;
            }
            Some(DfRow {
                n1: fields[1].parse().ok(),
                n2: fields[2].parse().ok(),
                n3: fields[3].parse().ok(),
                mount: fields[5..].join(" "),
            })
        })
        .collect()
}

const GIB: f64 = (1u64 << 30) as f64;

/// `bytes` as GiB or MiB with one decimal.
fn size(bytes: u64) -> String {
    let bytes = bytes as f64;
    if bytes >= GIB {
        format!("{:.1} GiB", bytes / GIB)
    } else {
        format!("{:.1} MiB", bytes / (1u64 << 20) as f64)
    }
}

fn ago(secs: i64) -> String {
    match secs {
        s if s < 90 => format!("{s} s ago"),
        s if s < 90 * 60 => format!("{} min ago", s / 60),
        s => format!("{} h ago", s / 3600),
    }
}

/// What is low, each as one phrase, in a fixed order: guest space, guest
/// inodes, the host pool, then exhausted quotas.
pub fn low(guest: Option<&Guest>, facts: &Facts, t: &Thresholds) -> Vec<String> {
    let mut low = Vec::new();
    for fs in guest.map(|g| g.filesystems.as_slice()).unwrap_or_default() {
        let free_percent = if fs.size_bytes == 0 {
            100.0
        } else {
            fs.free_bytes as f64 * 100.0 / fs.size_bytes as f64
        };
        if (fs.free_bytes as f64) < t.guest_free_gib * GIB {
            low.push(format!(
                "guest {} has {} free: below {} GiB",
                fs.mount,
                size(fs.free_bytes),
                t.guest_free_gib
            ));
        } else if free_percent < t.guest_free_percent {
            low.push(format!(
                "guest {} has {} free ({free_percent:.0} %): below {} %",
                fs.mount,
                size(fs.free_bytes),
                t.guest_free_percent
            ));
        }
        if let (Some(total), Some(free)) = (fs.inodes_total, fs.inodes_free) {
            let percent = free as f64 * 100.0 / total as f64;
            if percent < t.inodes_free_percent {
                low.push(format!(
                    "guest {} has {percent:.1} % of its inodes free: below {} %",
                    fs.mount, t.inodes_free_percent
                ));
            }
        }
    }
    match facts.pool {
        PoolLevel::Low => low.push("the host is low on space".into()),
        PoolLevel::Critical => low.push("the host is critically low on space".into()),
        PoolLevel::Ok | PoolLevel::Unknown => {}
    }
    for (what, left) in headroom(facts) {
        if left.is_some_and(|left| left <= 0) {
            low.push(format!("the team has no {what} left in its quota"));
        }
    }
    low
}

/// What the team's quota leaves per dimension: `None` is no limit.
fn headroom(facts: &Facts) -> [(&'static str, Option<i64>); 4] {
    let left = |max: Option<i64>, held: i64| max.map(|m| m - held);
    [
        (
            "machines",
            left(facts.quota.max_machines, facts.held.machines),
        ),
        ("vCPUs", left(facts.quota.max_vcpus, facts.held.vcpus)),
        (
            "MiB of memory",
            left(facts.quota.max_mem_mib, facts.held.mem_mib),
        ),
        (
            "GiB of disk",
            left(facts.quota.max_disk_gib, facts.held.disk_gib),
        ),
    ]
}

/// The tool's text. `guest` is the guest command's result: `Err` says why
/// its figures are missing, and the rest is still shown.
pub fn render(guest: &Result<Guest, String>, facts: &Facts, t: &Thresholds) -> String {
    let mut lines = Vec::new();
    let low = low(guest.as_ref().ok(), facts, t);
    lines.push(if low.is_empty() {
        "nothing is low".to_owned()
    } else {
        format!("low: {}", low.join("; "))
    });
    match guest {
        Ok(guest) => {
            lines.push("guest filesystems:".into());
            for fs in &guest.filesystems {
                let holds = match (fs.holds_workdir, fs.holds_root) {
                    (true, true) => " (working directory and /)",
                    (true, false) => " (working directory)",
                    (false, true) => " (/)",
                    (false, false) => "",
                };
                let inodes = match (fs.inodes_total, fs.inodes_free) {
                    (Some(total), Some(free)) => format!(
                        "; {free} of {total} inodes free ({:.0} %)",
                        free as f64 * 100.0 / total as f64
                    ),
                    _ => "; inodes not reported".into(),
                };
                lines.push(format!(
                    "  {}{holds}: {} free of {}, {} used{inodes}",
                    fs.mount,
                    size(fs.free_bytes),
                    size(fs.size_bytes),
                    size(fs.used_bytes)
                ));
            }
            let mut basics = Vec::new();
            match guest.mem_available_bytes {
                Some(bytes) => basics.push(format!("memory available {}", size(bytes))),
                None => basics.push("memory available not reported".into()),
            }
            if let Some(cpus) = guest.cpus {
                basics.push(format!("{cpus} CPUs"));
            }
            if let Some(load) = guest.load1 {
                basics.push(format!("load {load:.2} (1 min)"));
            }
            lines.push(format!("guest: {}", basics.join(", ")));
        }
        Err(why) => lines.push(format!("guest figures not read: {why}")),
    }
    let disk = match facts.disk_gib {
        Some(gib) => format!("{gib} GiB disk"),
        None => "disk size not recorded".into(),
    };
    let volume = match (facts.volume_used_bytes, facts.sample_age_secs) {
        (Some(used), Some(age)) if used >= 0 => format!(
            "; its volume holds {} (sampled {}; deleted files count until the guest discards them)",
            size(used as u64),
            ago(age.max(0))
        ),
        _ => "; no usage sample yet".into(),
    };
    lines.push(format!(
        "machine: {} vCPUs, {} MiB memory, {disk}{volume}",
        facts.vcpus, facts.mem_mib
    ));
    let quota: Vec<String> = headroom(facts)
        .iter()
        .map(|(what, left)| match left {
            Some(left) => format!("{} {what}", left.max(&0)),
            None => format!("no limit on {what}"),
        })
        .collect();
    lines.push(format!("team quota left: {}", quota.join(", ")));
    lines.push(format!("host: {}", facts.pool.as_str()));
    lines.join("\n")
}

/// The phrase in `text` that makes the control plane append the status to a
/// `bash` result, if any.
pub fn disk_trouble(text: &str) -> Option<&'static str> {
    DISK_TROUBLE
        .iter()
        .copied()
        .find(|phrase| text.contains(phrase))
}

/// A `machine_status` call's arguments: none. Anything else is refused, so
/// the model never believes an option took effect.
pub fn check_arguments(arguments: &Value) -> Result<(), String> {
    match arguments {
        Value::Null => Ok(()),
        Value::Object(map) if map.is_empty() => Ok(()),
        _ => Err(format!(
            "{NAME} takes no arguments; call it with {{}} (got {})",
            super::cut(&arguments.to_string(), 200)
        )),
    }
}

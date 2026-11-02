use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::cert::CertAccess;
use crate::net::Slot;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Image {
    pub name: String,
    pub os: String,
    pub kernel_path: PathBuf,
    pub size_gib: u32,
    pub created_at_unix: u64,
    /// The staged artifact it was materialized from. Such an image is
    /// private: a machine is created from it only by a request that names
    /// this artifact (a template the control plane authorized). Images an
    /// operator imported from paths have none and are the public base images.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub artifact: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StopKind {
    /// The guest powered itself off when asked.
    Clean,
    /// The guest did not power off in time and the VMM was killed.
    Forced,
    /// The VMM process disappeared without being asked to stop.
    Crashed,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "state")]
pub enum Power {
    Stopped { last_stop: Option<StopKind> },
    Running { pid: u32 },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Machine {
    pub name: String,
    pub image: String,
    pub vcpus: u8,
    pub mem_mib: u32,
    pub disk_gib: u32,
    pub slot: Slot,
    pub power: Power,
    pub cloned_from: Option<String>,
    pub created_at_unix: u64,
    /// Who may log in with a certificate. `None` means no certificate is
    /// accepted; the host key only authorizes the fixed poweroff helper.
    #[serde(default)]
    pub cert_access: Option<CertAccess>,
}

impl Machine {
    pub fn is_running(&self) -> bool {
        matches!(self.power, Power::Running { .. })
    }
}

/// What `machine show` prints: the stored record plus the addresses derived
/// from its slot.
#[derive(Debug, Serialize)]
pub struct MachineView<'a> {
    #[serde(flatten)]
    pub machine: &'a Machine,
    pub guest_ip: String,
    pub host_ip: String,
    pub mac: String,
    pub tap: String,
    pub dataset: String,
    /// Durable launch intent needs quiescence-checked reconciliation.
    pub launch_incomplete: bool,
    /// A point-in-time obstruction; reconciliation always rechecks it.
    pub launch_recovery_reason: Option<String>,
    /// The guest's SSH host key (`<type> <key>`), for clients to pin.
    pub host_key: Option<String>,
}

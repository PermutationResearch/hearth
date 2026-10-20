use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::receipt::RootChallenge;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Error {
    Invalid(&'static str),
    Signature,
    WrongPeer,
    WrongMachine,
    UntrustedArtifact,
    Expired,
    Future,
    ClockRegression,
    StaleEpoch,
    Replay,
    ImmutableBinding,
    StopUnproven,
    NotActive,
    Capacity,
    UnknownSession,
}
impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}
impl std::error::Error for Error {}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "u32", into = "u32")]
pub struct GuestUid(u32);
impl GuestUid {
    pub fn new(uid: u32) -> Result<Self, Error> {
        if (2000..=59999).contains(&uid) {
            Ok(Self(uid))
        } else {
            Err(Error::Invalid("guest UID"))
        }
    }
    pub fn get(self) -> u32 {
        self.0
    }
}
impl TryFrom<u32> for GuestUid {
    type Error = Error;
    fn try_from(uid: u32) -> Result<Self, Error> {
        Self::new(uid)
    }
}
impl From<GuestUid> for u32 {
    fn from(uid: GuestUid) -> Self {
        uid.0
    }
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Artifact {
    pub name: String,
    pub sha256: String,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LaunchBinding {
    pub team: Uuid,
    pub person: Uuid,
    pub machine: Uuid,
    pub thread: Uuid,
    pub run: Uuid,
    pub epoch: u64,
    pub uid: GuestUid,
    pub login: String,
    pub workspace: String,
    pub state_directory: String,
    pub artifact: Artifact,
    pub policy_sha256: String,
    pub model_route: String,
}
impl LaunchBinding {
    /// Identity projection only. A handle is not an admission, signature or cleanup proof.
    pub fn handle(&self) -> SessionHandle {
        SessionHandle {
            thread: self.thread,
            run: self.run,
            epoch: self.epoch,
        }
    }
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LeaseClaims {
    pub version: u32,
    pub binding: LaunchBinding,
    pub issued_at: u64,
    pub expires_at: u64,
    pub sequence: u64,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SignedLease {
    pub claims: LeaseClaims,
    pub signature: String,
}
#[derive(Clone, Debug)]
pub struct Limits {
    pub max_lease_seconds: u64,
    pub max_bindings: usize,
    pub max_wire_bytes: usize,
}
impl Default for Limits {
    fn default() -> Self {
        Self {
            max_lease_seconds: 60,
            max_bindings: 1024,
            max_wire_bytes: 16 * 1024,
        }
    }
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionHandle {
    pub(crate) thread: Uuid,
    pub(crate) run: Uuid,
    pub(crate) epoch: u64,
}
impl SessionHandle {
    pub fn thread(&self) -> Uuid {
        self.thread
    }
    pub fn run(&self) -> Uuid {
        self.run
    }
    pub fn epoch(&self) -> u64 {
        self.epoch
    }
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum StopReason {
    Cancelled,
    LeaseExpired,
    Completed,
    Revoked,
    Shutdown,
    TransportLost,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Status {
    Active,
    Stopping(StopReason),
    Stopped,
    CleanupUncertain,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StopDirective {
    pub handle: SessionHandle,
    pub reason: StopReason,
}
/// Observations from the trusted root launcher, never values asserted by an adapter.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CleanupReport {
    pub cgroup_empty: bool,
    pub leader_reaped: bool,
    pub ipc_closed: bool,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Record {
    pub claims: LeaseClaims,
    pub status: Status,
}
/// Store atomically in root-protected durable storage before acknowledging authority.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Snapshot {
    pub(crate) records: Vec<Record>,
    pub(crate) last_now: u64,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum ServiceRequest {
    LaunchAuthenticated {
        lease: SignedLease,
        launch_document: serde_json::Value,
        challenge: RootChallenge,
    },
    WaitStoppedAuthenticated {
        handle: SessionHandle,
        challenge: RootChallenge,
    },
    StopAndWaitAuthenticated {
        handle: SessionHandle,
        reason: StopReason,
        challenge: RootChallenge,
    },
    Launch {
        lease: SignedLease,
        launch_document: serde_json::Value,
    },
    Renew {
        handle: SessionHandle,
        lease: SignedLease,
    },
    Stop {
        handle: SessionHandle,
        reason: StopReason,
    },
    WaitStopped {
        handle: SessionHandle,
    },
    StopAndWait {
        handle: SessionHandle,
        reason: StopReason,
    },
}

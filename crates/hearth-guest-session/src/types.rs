//! Guest-session authority, lease and lifecycle types.

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::receipt::RootChallenge;

/// A guest-session contract or authority check failed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Error {
    /// Input or configuration failed a contract check.
    Invalid(&'static str),
    /// A lease signature is missing, malformed, or invalid.
    Signature,
    /// The authenticated peer does not match the lease or session.
    WrongPeer,
    /// The lease targets a different machine.
    WrongMachine,
    /// The requested artifact does not match the trusted allowlist.
    UntrustedArtifact,
    /// The lease has expired.
    Expired,
    /// The lease was issued after the supplied current time.
    Future,
    /// The supplied clock moved backward relative to observed authority state.
    ClockRegression,
    /// The session epoch is stale.
    StaleEpoch,
    /// A lease sequence or renewal timing would replay older authority.
    Replay,
    /// A request attempts to change a binding that must remain fixed.
    ImmutableBinding,
    /// Required stop or cleanup evidence has not been established.
    StopUnproven,
    /// The session is not active for the requested operation.
    NotActive,
    /// The supervisor's retained-binding limit was reached.
    Capacity,
    /// The session handle does not identify a stored session.
    UnknownSession,
}
impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}
impl std::error::Error for Error {}
/// A guest user ID in the inclusive range 2000 through 59999.
///
/// Construction and deserialization reject IDs outside that range. This
/// validates the number only; it does not authenticate the peer using it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "u32", into = "u32")]
pub struct GuestUid(u32);
impl GuestUid {
    /// Validate a numeric guest user ID.
    pub fn new(uid: u32) -> Result<Self, Error> {
        if (2000..=59999).contains(&uid) {
            Ok(Self(uid))
        } else {
            Err(Error::Invalid("guest UID"))
        }
    }
    /// The validated numeric user ID.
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
/// The name and SHA-256 pin of an artifact requested by a lease.
///
/// Deserialization alone does not validate the fields or authorize the artifact.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Artifact {
    /// Artifact name selected from the launcher's allowlist.
    pub name: String,
    /// Advertised artifact SHA-256 digest.
    pub sha256: String,
}
/// Session identity and launch parameters carried by lease claims.
///
/// A binding is data, not an admission or authorization proof. The supervisor
/// validates it against the peer, machine, allowlist and other constraints.
/// Renewals must retain the binding; a later run may change its run ID, epoch
/// and state directory while retaining the rest of its scope.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LaunchBinding {
    /// Team that owns the session.
    pub team: Uuid,
    /// Person on whose behalf the session runs.
    pub person: Uuid,
    /// Machine on which the session is admitted.
    pub machine: Uuid,
    /// Thread owning the session.
    pub thread: Uuid,
    /// Run identified by this binding.
    pub run: Uuid,
    /// Session epoch used to fence older authority.
    pub epoch: u64,
    /// Guest user ID that must match the authenticated peer.
    pub uid: GuestUid,
    /// Non-root guest login used to determine the person's home directory.
    pub login: String,
    /// Workspace path within the person's home directory.
    pub workspace: String,
    /// Run-specific state path within the person's home directory.
    pub state_directory: String,
    /// Artifact identity and digest selected for this session.
    pub artifact: Artifact,
    /// SHA-256 digest of the policy bound to this session.
    pub policy_sha256: String,
    /// Managed model route bound to this session.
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
/// Versioned authority claims for a short-lived guest-session lease.
///
/// Constructing or deserializing claims does not authenticate them. Admission
/// and renewal enforce signature, timing, sequence and binding requirements.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LeaseClaims {
    /// Lease contract version.
    pub version: u32,
    /// Session identity and launch parameters.
    pub binding: LaunchBinding,
    /// Issuance time in Unix seconds.
    pub issued_at: u64,
    /// Expiration time in Unix seconds.
    pub expires_at: u64,
    /// Lease sequence used to reject stale renewals.
    pub sequence: u64,
}
/// Claims and their issuer signature; parsing alone does not verify the signature.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SignedLease {
    /// Claims covered by the signature.
    pub claims: LeaseClaims,
    /// Encoded issuer signature.
    pub signature: String,
}
/// Supervisor limits for lease lifetime, retained bindings and wire size.
///
/// Defaults are 60 seconds, 1024 bindings and 16 KiB. The supervisor validates
/// configured limits when it is constructed.
#[derive(Clone, Debug)]
pub struct Limits {
    /// Maximum lease lifetime in seconds.
    pub max_lease_seconds: u64,
    /// Maximum retained session bindings.
    pub max_bindings: usize,
    /// Maximum serialized lease size in bytes.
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
/// Session identity projected from a binding.
///
/// A handle identifies a session; it is not an admission or cleanup proof.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionHandle {
    pub(crate) thread: Uuid,
    pub(crate) run: Uuid,
    pub(crate) epoch: u64,
}
impl SessionHandle {
    /// Thread identifier in this handle.
    pub fn thread(&self) -> Uuid {
        self.thread
    }
    /// Run identifier in this handle.
    pub fn run(&self) -> Uuid {
        self.run
    }
    /// Session epoch in this handle.
    pub fn epoch(&self) -> u64 {
        self.epoch
    }
}
/// Why the root service requests a session stop.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum StopReason {
    /// The session was cancelled.
    Cancelled,
    /// Its lease expired.
    LeaseExpired,
    /// Its work completed.
    Completed,
    /// Its authority was revoked.
    Revoked,
    /// The service is shutting down.
    Shutdown,
    /// The session transport was lost.
    TransportLost,
}
/// The supervisor's authority and cleanup state for a session.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Status {
    /// Authority is active, subject to lease checks.
    Active,
    /// Stop intent is recorded; cleanup has not yet been proved.
    Stopping(StopReason),
    /// Root-observed cleanup requirements were satisfied.
    Stopped,
    /// Required cleanup evidence is incomplete or requires reconciliation.
    CleanupUncertain,
}
/// Stop intent for a session, to be acted on by the trusted launcher.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StopDirective {
    /// Session to stop.
    pub handle: SessionHandle,
    /// Reason recorded for the stop.
    pub reason: StopReason,
}
/// Observations from the trusted root launcher, never values asserted by an adapter.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CleanupReport {
    /// The session's cgroup is empty.
    pub cgroup_empty: bool,
    /// The session leader was reaped.
    pub leader_reaped: bool,
    /// Session IPC was closed.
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

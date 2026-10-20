use crate::{Artifact, Error, SignedLease};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use uuid::Uuid;

#[derive(Debug)]
pub enum LaunchError {
    Contract(Error),
    Io(std::io::Error),
    Invalid(&'static str),
    Unqualified(&'static str),
    Timeout,
    UnitFailed,
    CleanupUncertain,
}
impl std::fmt::Display for LaunchError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Contract(e) => write!(f, "{e}"),
            Self::Io(e) => write!(f, "I/O: {}", e.kind()),
            other => write!(f, "{other:?}"),
        }
    }
}
impl std::error::Error for LaunchError {}
impl From<std::io::Error> for LaunchError {
    fn from(e: std::io::Error) -> Self {
        Self::Io(e)
    }
}
impl From<Error> for LaunchError {
    fn from(e: Error) -> Self {
        Self::Contract(e)
    }
}
pub type LaunchResult<T> = Result<T, LaunchError>;
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FilePin {
    pub path: PathBuf,
    pub sha256: String,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InstalledArtifact {
    pub artifact: Artifact,
    pub executable: PathBuf,
    pub arguments: Vec<String>,
    pub provider: String,
    pub immutable_files: Vec<FilePin>,
    /// Native artifact pin covers exact manifest bytes; entrypoint has a distinct pin.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bundle: Option<crate::BundleInstall>,
}
/// Operator configuration, read only from protected root-owned paths.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RootConfig {
    pub machine: Uuid,
    pub issuer_public_key: Vec<u8>,
    pub bootstrap: FilePin,
    pub systemd_run: FilePin,
    pub systemctl: FilePin,
    pub setpriv: FilePin,
    pub state_root: PathBuf,
    pub runtime_root: PathBuf,
    pub gateway_socket: PathBuf,
    pub artifacts: Vec<InstalledArtifact>,
}
impl RootConfig {
    /// Validates the supported operator layout; filesystem protection is checked separately.
    pub fn validate_layout(&self) -> LaunchResult<()> {
        let state = self
            .state_root
            .to_str()
            .ok_or(LaunchError::Invalid("UTF-8 root layout"))?;
        let runtime = self
            .runtime_root
            .to_str()
            .ok_or(LaunchError::Invalid("UTF-8 root layout"))?;
        if state == "/var/lib/hearth-provider" && runtime == "/run/hearth-provider" {
            return Ok(());
        }
        let suffix = state
            .strip_prefix("/var/lib/hearth-provider-test-")
            .filter(|s| {
                !s.is_empty()
                    && s.len() <= 64
                    && s.bytes()
                        .all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_')
            })
            .ok_or(LaunchError::Invalid(
                "protected operator/test root layout required",
            ))?;
        if runtime != format!("/run/hearth-provider-test-{suffix}") {
            return Err(LaunchError::Invalid("state/runtime identity mismatch"));
        }
        Ok(())
    }
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InodeIdentity {
    pub device: u64,
    pub inode: u64,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NativeAdmission {
    pub bundle: InodeIdentity,
    pub state_parent: InodeIdentity,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
/// Internal root-protected credential, never an untrusted socket request.
pub struct AdmissionEnvelope {
    pub observed_peer_uid: u32,
    pub lease: SignedLease,
    pub workspace_device: u64,
    pub workspace_inode: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub native_admission: Option<NativeAdmission>,
    /// Root-only local mapping, never copied from the untrusted launch document.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gateway_socket_override: Option<PathBuf>,
}

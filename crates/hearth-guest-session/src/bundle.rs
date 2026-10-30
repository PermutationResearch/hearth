//! Native bundle identity contracts. Metadata decoding does not establish filesystem trust.
//! New native seams remain fail-closed until independently qualified.
use crate::{Artifact, FilePin, GuestUid, InstalledArtifact, LaunchError, LaunchResult};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::fs::File;
use std::path::PathBuf;
use uuid::Uuid;

/// Operator-selected bundle location and entrypoint pin.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BundleInstall {
    /// Absolute root directory of the installed bundle.
    pub root: PathBuf,
    /// Lowercase SHA-256 digest expected for the entrypoint file.
    pub entrypoint_sha256: String,
}

/// One manifest inventory entry, relative to the bundle root.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum BundleEntry {
    /// A regular file and its content digest.
    File {
        /// Relative file path.
        path: String,
        /// Lowercase SHA-256 digest of the file bytes.
        sha256: String,
    },
    /// A symbolic link and its declared relative target.
    Symlink {
        /// Relative link path.
        path: String,
        /// Relative link target.
        target: String,
        /// SHA-256 digest of the UTF-8 text `symlink:` followed by the target.
        sha256: String,
    },
}
/// Validated, digest-pinned metadata for a bundle inventory.
///
/// Decoding this value does not verify the installed filesystem tree.
#[derive(Debug)]
pub struct BundleManifest {
    digest: String,
    architecture: String,
    entries: Vec<BundleEntry>,
}
impl BundleManifest {
    /// Parses bounded v2 metadata against an independent exact-byte digest.
    /// This never proves ownership, permissions, tree contents, or runtime qualification.
    pub fn decode(bytes: &[u8], expected_manifest_sha256: &str) -> LaunchResult<Self> {
        if bytes.len() > 8 * 1024 * 1024
            || !valid_digest(expected_manifest_sha256)
            || format!("{:x}", Sha256::digest(bytes)) != expected_manifest_sha256
        {
            return Err(LaunchError::Invalid(
                "bounded pinned bundle manifest required",
            ));
        }
        let document: ManifestDocument = serde_json::from_slice(bytes)
            .map_err(|_| LaunchError::Invalid("strict v2 bundle manifest required"))?;
        if document.version != 2
            || document.platform != "linux"
            || !matches!(document.architecture.as_str(), "arm64" | "x64")
            || document.production_available
            || document.versions.node != "24.21.0"
            || document.versions.acp != "1.9.0"
            || document.versions.codex != "0.163.0"
            || document.versions.claude_agent_sdk != "0.3.302"
            || document.requirements.len() > 100
            || document.requirements.iter().any(|v| v.len() > 4096)
            || document.files.is_empty()
            || document.files.len() > 30000
        {
            return Err(LaunchError::Invalid("bundle metadata pins or bounds"));
        }
        let mut paths = HashSet::new();
        for entry in &document.files {
            let (path, digest) = match entry {
                BundleEntry::File { path, sha256 } => (path, sha256),
                BundleEntry::Symlink {
                    path,
                    target,
                    sha256,
                } => {
                    validate_target(path, target)?;
                    if format!(
                        "{:x}",
                        Sha256::digest(format!("symlink:{target}").as_bytes())
                    ) != *sha256
                    {
                        return Err(LaunchError::Invalid("bundle symlink target digest"));
                    }
                    (path, sha256)
                }
            };
            if !relative_path(path)
                || path == "manifest.json"
                || !valid_digest(digest)
                || !paths.insert(path.as_str())
            {
                return Err(LaunchError::Invalid("bundle inventory path or digest"));
            }
        }
        Ok(Self {
            digest: expected_manifest_sha256.into(),
            architecture: document.architecture,
            entries: document.files,
        })
    }
    /// Returns the expected digest of the exact manifest bytes.
    pub fn digest(&self) -> &str {
        &self.digest
    }
    /// Returns the declared, validated architecture identifier.
    pub fn architecture(&self) -> &str {
        &self.architecture
    }
    /// Returns the validated manifest entries in document order.
    pub fn entries(&self) -> &[BundleEntry] {
        &self.entries
    }
    /// Binds a protected document to the signed artifact and operator installation.
    /// The result is metadata only; native execution remains independently gated.
    pub fn bind_launch_document(
        &self,
        installed: &InstalledArtifact,
        signed_artifact: &Artifact,
        mut document: Value,
    ) -> LaunchResult<Value> {
        let identity = installed.identity()?;
        if identity.manifest.is_none()
            || signed_artifact != &installed.artifact
            || signed_artifact.sha256 != self.digest
        {
            return Err(LaunchError::Invalid(
                "signed whole-bundle identity mismatch",
            ));
        }
        let entrypoint = self.entries.iter().find(|entry| matches!(entry,
            BundleEntry::File {path,sha256} if path == "hearth-acp" && sha256 == &identity.entrypoint.sha256));
        if entrypoint.is_none()
            || !document.is_object()
            || document.get("provider").and_then(Value::as_str) != Some(installed.provider.as_str())
        {
            return Err(LaunchError::Invalid(
                "bundle entrypoint or launch provider mismatch",
            ));
        }
        let admission = serde_json::json!({"manifestSha256":self.digest});
        if document
            .get("runtimeAdmission")
            .is_some_and(|existing| existing != &admission)
        {
            return Err(LaunchError::Invalid("runtime admission substitution"));
        }
        document["runtimeAdmission"] = admission;
        if serde_json::to_vec(&document)
            .map_err(|_| LaunchError::Invalid("launch JSON"))?
            .len()
            > 16 * 1024
        {
            return Err(LaunchError::Invalid("native launch credential bound"));
        }
        Ok(document)
    }
}

/// Distinct pins; this value does not itself prove installed filesystem integrity.
#[derive(Clone, Debug)]
pub struct ArtifactIdentity {
    /// Artifact identity carried by the signed lease.
    pub signed_artifact: Artifact,
    /// Executable file and its distinct content pin.
    pub entrypoint: FilePin,
    /// Manifest pin for a native bundle, absent for the synthetic artifact.
    pub manifest: Option<FilePin>,
}
impl InstalledArtifact {
    /// Derives the supported artifact pins without verifying their filesystem contents.
    pub fn identity(&self) -> LaunchResult<ArtifactIdentity> {
        if !valid_digest(&self.artifact.sha256) || !absolute_path(&self.executable) {
            return Err(LaunchError::Invalid("artifact identity pin"));
        }
        let (entrypoint_digest, manifest) = match (self.provider.as_str(), &self.bundle) {
            ("synthetic", None) => (self.artifact.sha256.clone(), None),
            ("codex" | "claude_agent", Some(bundle))
                if absolute_path(&bundle.root)
                    && self.executable == bundle.root.join("hearth-acp")
                    && valid_digest(&bundle.entrypoint_sha256)
                    && self.arguments.is_empty()
                    && self.immutable_files.is_empty() =>
            {
                (
                    bundle.entrypoint_sha256.clone(),
                    Some(FilePin {
                        path: bundle.root.join("manifest.json"),
                        sha256: self.artifact.sha256.clone(),
                    }),
                )
            }
            _ => {
                return Err(LaunchError::Invalid(
                    "fixed installed provider bundle required",
                ));
            }
        };
        Ok(ArtifactIdentity {
            signed_artifact: self.artifact.clone(),
            entrypoint: FilePin {
                path: self.executable.clone(),
                sha256: entrypoint_digest,
            },
            manifest,
        })
    }
    /// A valid manifest never enables native execution by itself.
    pub fn native_execution_admission(&self) -> LaunchResult<()> {
        Err(LaunchError::Unqualified(
            "native runtime qualification required",
        ))
    }
}
/// Fixed resource and deadline settings for an installed artifact.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ResourceProfile {
    /// Service memory ceiling in mebibytes.
    pub memory_mib: u32,
    /// Service CPU quota as a percentage of one CPU.
    pub cpu_percent: u32,
    /// Maximum number of service tasks.
    pub tasks_max: u32,
    /// Startup deadline in seconds.
    pub startup_seconds: u64,
    /// Service stop deadline in seconds.
    pub stop_seconds: u64,
}
impl ResourceProfile {
    /// Fixed reviewed profiles; no caller-supplied privileged resource values.
    pub fn for_installed(installed: &InstalledArtifact) -> LaunchResult<Self> {
        installed.identity()?;
        Ok(if installed.provider == "synthetic" {
            Self {
                memory_mib: 256,
                cpu_percent: 50,
                tasks_max: 64,
                startup_seconds: 7,
                stop_seconds: 3,
            }
        } else {
            Self {
                memory_mib: 1200,
                cpu_percent: 150,
                tasks_max: 128,
                startup_seconds: 30,
                stop_seconds: 3,
            }
        })
    }
}

/// Root-only absent-leaf preparation anchored to an already securely walked parent.
/// It holds the parent inode; it does not reserve the leaf against its owning person.
/// The adapter must still create the leaf exclusively after dropping privileges.
#[derive(Debug)]
pub struct PreparedNativeState {
    parent: File,
    run: Uuid,
}
impl PreparedNativeState {
    /// Checks a private parent directory and confirms the run leaf is absent.
    pub fn prepare(parent: File, run: Uuid, uid: GuestUid) -> LaunchResult<Self> {
        crate::rootfs::require_root()?;
        use std::os::unix::fs::MetadataExt;
        let metadata = parent.metadata()?;
        if !metadata.is_dir()
            || metadata.uid() != uid.get()
            || metadata.mode() & 0o077 != 0
            || run.is_nil()
        {
            return Err(LaunchError::Invalid("private person state parent required"));
        }
        let leaf = crate::rootfs::fd_path(&parent).join(run.to_string());
        match std::fs::symlink_metadata(&leaf) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Self { parent, run }),
            Err(error) => Err(error.into()),
            Ok(_) => Err(LaunchError::Invalid("fresh native state leaf required")),
        }
    }
    pub(crate) fn parent_file(&self) -> &File {
        &self.parent
    }
    /// Returns the descriptor-relative path to the not-yet-reserved run leaf.
    pub fn leaf_path(&self) -> PathBuf {
        crate::rootfs::fd_path(&self.parent).join(self.run.to_string())
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct ManifestDocument {
    version: u32,
    platform: String,
    architecture: String,
    versions: ManifestVersions,
    production_available: bool,
    requirements: Vec<String>,
    files: Vec<BundleEntry>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct ManifestVersions {
    node: String,
    acp: String,
    codex: String,
    claude_agent_sdk: String,
}
fn valid_digest(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}
fn relative_path(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 4096
        && !value.starts_with('/')
        && !value.bytes().any(|b| b < 32 || b == 127)
        && value
            .split('/')
            .all(|c| !c.is_empty() && c != "." && c != "..")
        && value.split('/').count() <= 64
}
fn absolute_path(value: &std::path::Path) -> bool {
    value
        .to_str()
        .is_some_and(|text| text.starts_with('/') && relative_path(&text[1..]))
}
fn validate_target(path: &str, target: &str) -> LaunchResult<()> {
    if target.is_empty()
        || target.len() > 4096
        || target.starts_with('/')
        || target.bytes().any(|b| b < 32 || b == 127)
    {
        return Err(LaunchError::Invalid("bounded relative symlink target"));
    }
    let mut depth = path.split('/').count().saturating_sub(1);
    for component in target.split('/') {
        match component {
            ".." => {
                depth = depth
                    .checked_sub(1)
                    .ok_or(LaunchError::Invalid("symlink escapes bundle"))?;
            }
            "" | "." => {}
            _ => {
                depth += 1;
                if depth > 64 {
                    return Err(LaunchError::Invalid("symlink depth"));
                }
            }
        }
    }
    Ok(())
}

/// Root-only independently checked installed tree, never deserializable from caller JSON.
/// Root inventory admission does not qualify native execution or provider policy.
#[derive(Debug)]
pub struct VerifiedBundle {
    root: File,
    entrypoint: File,
    manifest: BundleManifest,
    installed: InstalledArtifact,
}
impl VerifiedBundle {
    /// Opens and verifies the installed tree under root authority.
    pub fn open(installed: &InstalledArtifact) -> LaunchResult<Self> {
        verify::open(installed)
    }
    /// Returns the verified tree's decoded manifest metadata.
    pub fn manifest(&self) -> &BundleManifest {
        &self.manifest
    }
    /// Returns the retained descriptor for the verified entrypoint.
    pub fn entrypoint(&self) -> &File {
        &self.entrypoint
    }
    /// Valid only while this object retains the trusted root descriptor.
    pub(crate) fn root_file(&self) -> &File {
        &self.root
    }
    /// Returns a descriptor-relative root path valid while this value is retained.
    pub fn root_path(&self) -> PathBuf {
        crate::rootfs::fd_path(&self.root)
    }
    /// Binds launch metadata to the verified bundle's signed identity.
    pub fn bind_launch_document(
        &self,
        signed_artifact: &Artifact,
        document: Value,
    ) -> LaunchResult<Value> {
        self.manifest
            .bind_launch_document(&self.installed, signed_artifact, document)
    }
}

#[path = "bundle_verify.rs"]
mod verify;

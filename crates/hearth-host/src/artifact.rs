//! A staged image artifact: the manifest a build writes beside its outputs,
//! and the checks the materializer runs on the host's own copy of it.
//!
//! The manifest is versioned and strict: unknown fields are refused. It names
//! the two payload files by bare file name, with their SHA-256 digests, the
//! target system and the build's provenance. The materializer checks the
//! digests, the system and each payload's own header (a kernel for that
//! system; an ext4 or squashfs root filesystem). It records the provenance as
//! given: it does not verify Nix signatures, which the transfer that brings
//! the outputs to the host checks before they are staged.

use std::collections::BTreeMap;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::host::MAX_DISK_GIB;
use crate::model::Image;
use crate::{Error, Result, bail, names};

pub const VERSION: u32 = 1;
/// The manifest's file name in an artifact directory.
pub const MANIFEST: &str = "manifest.json";
pub const MAX_MANIFEST_BYTES: u64 = 64 << 10;
pub const MAX_KERNEL_BYTES: u64 = 512 << 20;
/// The systems a host boots guests for, as Nix names them.
pub const SYSTEMS: [&str; 2] = ["aarch64-linux", "x86_64-linux"];

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub version: u32,
    pub image: ImageSpec,
    /// The system the outputs were built for, e.g. `aarch64-linux`.
    pub system: String,
    pub rootfs: RootfsFile,
    pub kernel: KernelFile,
    pub provenance: Provenance,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ImageSpec {
    pub name: String,
    /// `ubuntu` or `nixos`: how accounts are written into its machines.
    pub os: String,
    pub size_gib: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RootfsFormat {
    Ext4,
    Squashfs,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RootfsFile {
    pub file: String,
    pub format: RootfsFormat,
    pub sha256: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct KernelFile {
    pub file: String,
    pub sha256: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Provenance {
    /// The source revision the outputs were built from (a git commit).
    pub source_revision: String,
    /// SHA-256 of the guest image's lock file.
    pub guest_lock_sha256: String,
    /// Tool name to version, as the build reports them.
    #[serde(default)]
    pub tools: BTreeMap<String, String>,
    /// Output name to the store path it was built as.
    #[serde(default)]
    pub outputs: BTreeMap<String, String>,
    /// Signatures over the outputs, as the build recorded them; not checked
    /// here.
    #[serde(default)]
    pub signatures: Vec<String>,
    /// What the build and the transfer verified, in their words; not checked
    /// here.
    #[serde(default)]
    pub verification: Vec<String>,
}

/// What a host keeps about an image it materialized from an artifact, keyed
/// by the artifact's id.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Receipt {
    pub version: u32,
    pub artifact: String,
    pub manifest_sha256: String,
    /// The import that made the image; its dataset carries it as
    /// `hearth:import`.
    pub import: String,
    pub image: Image,
    pub dataset: String,
    pub system: String,
    pub rootfs: RootfsFile,
    pub kernel: KernelFile,
    pub provenance: Provenance,
}

impl Manifest {
    pub fn parse(bytes: &[u8]) -> Result<Manifest> {
        let manifest: Manifest = serde_json::from_slice(bytes)
            .map_err(|err| Error::msg(format!("invalid manifest: {err}")))?;
        manifest.validate()?;
        Ok(manifest)
    }

    fn validate(&self) -> Result<()> {
        if self.version != VERSION {
            bail!(
                "unsupported manifest version {} (this host reads {VERSION})",
                self.version
            );
        }
        names::validate("image", &self.image.name)?;
        if !matches!(self.image.os.as_str(), "ubuntu" | "nixos") {
            bail!(
                "unsupported image os {:?}: use ubuntu or nixos",
                self.image.os
            );
        }
        if !(1..=MAX_DISK_GIB).contains(&self.image.size_gib) {
            bail!(
                "image size must be between 1 and {MAX_DISK_GIB} GiB, got {}",
                self.image.size_gib
            );
        }
        if !SYSTEMS.contains(&self.system.as_str()) {
            bail!(
                "unsupported system {:?}: use one of {}",
                self.system,
                SYSTEMS.join(", ")
            );
        }
        file_name("rootfs", &self.rootfs.file)?;
        file_name("kernel", &self.kernel.file)?;
        if self.rootfs.file == self.kernel.file {
            bail!("the rootfs and the kernel must be different files");
        }
        validate_digest("rootfs", &self.rootfs.sha256)?;
        validate_digest("kernel", &self.kernel.sha256)?;
        let p = &self.provenance;
        if !(p.source_revision.len() == 40 || p.source_revision.len() == 64)
            || !lower_hex(&p.source_revision)
        {
            bail!("provenance source_revision must be a 40- or 64-digit lowercase hex commit");
        }
        validate_digest("guest lock", &p.guest_lock_sha256)?;
        bounded("tools", p.tools.len(), 32)?;
        for (tool, version) in &p.tools {
            text("tool name", tool, 64)?;
            text("tool version", version, 128)?;
        }
        bounded("outputs", p.outputs.len(), 8)?;
        for (output, path) in &p.outputs {
            text("output name", output, 64)?;
            text("output path", path, 256)?;
            if !path.starts_with("/nix/store/") || path.contains("/../") || path.ends_with("/..") {
                bail!("output {output} is not a Nix store path: {path:?}");
            }
        }
        bounded("signatures", p.signatures.len(), 16)?;
        for signature in &p.signatures {
            text("signature", signature, 256)?;
        }
        bounded("verification", p.verification.len(), 32)?;
        for line in &p.verification {
            text("verification entry", line, 512)?;
        }
        Ok(())
    }
}

/// An artifact id: 32 lowercase hex digits, as `stage` makes them.
pub fn validate_id(what: &str, id: &str) -> Result<()> {
    if id.len() != 32 || !lower_hex(id) {
        bail!("invalid {what} {id:?}: expected 32 lowercase hex digits");
    }
    Ok(())
}

pub fn validate_digest(what: &str, digest: &str) -> Result<()> {
    if digest.len() != 64 || !lower_hex(digest) {
        bail!("invalid {what} sha256 {digest:?}: expected 64 lowercase hex digits");
    }
    Ok(())
}

/// A payload is named by a bare file name inside the artifact directory: no
/// path separator, no leading dot, nothing but letters, digits, `.`, `_` and
/// `-`.
fn file_name(what: &str, name: &str) -> Result<()> {
    let ok = !name.is_empty()
        && name.len() <= 64
        && !name.starts_with('.')
        && name != MANIFEST
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'));
    if !ok {
        bail!(
            "invalid {what} file name {name:?}: use a bare file name of letters, digits, '.', '_' and '-'"
        );
    }
    Ok(())
}

fn bounded(what: &str, len: usize, most: usize) -> Result<()> {
    if len > most {
        bail!("provenance has {len} {what}; at most {most}");
    }
    Ok(())
}

fn text(what: &str, value: &str, most: usize) -> Result<()> {
    if value.is_empty() || value.len() > most || value.chars().any(char::is_control) {
        bail!("invalid {what} {value:?}: 1-{most} bytes, no control characters");
    }
    Ok(())
}

fn lower_hex(s: &str) -> bool {
    s.bytes()
        .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// The lowercase hex SHA-256 of `bytes`.
pub fn sha256_bytes(bytes: &[u8]) -> String {
    hex(&Sha256::digest(bytes))
}

/// The lowercase hex SHA-256 of a whole file, read from its start.
pub fn sha256_file(file: &mut File) -> Result<String> {
    file.seek(SeekFrom::Start(0))?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hex(&hasher.finalize()))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// The system a kernel boots on, from its header: an ELF executable (x86_64
/// or aarch64), an arm64 `Image`, or an x86 bzImage. `None` when it is none
/// of these.
pub fn kernel_system(file: &mut File) -> Result<Option<&'static str>> {
    let head = head(file, 1024)?;
    if head.starts_with(b"\x7fELF") && head.len() >= 20 && head[4] == 2 && head[5] == 1 {
        return Ok(match u16::from_le_bytes([head[18], head[19]]) {
            62 => Some("x86_64-linux"),
            183 => Some("aarch64-linux"),
            _ => None,
        });
    }
    if head.get(56..60) == Some(b"ARM\x64") {
        return Ok(Some("aarch64-linux"));
    }
    if head.get(0x202..0x206) == Some(b"HdrS") {
        return Ok(Some("x86_64-linux"));
    }
    Ok(None)
}

/// The filesystem a root image holds, from its superblock: ext2/3/4 (magic
/// `0xEF53` at byte 1080) or squashfs (`hsqs` at its start).
pub fn rootfs_format(file: &mut File) -> Result<Option<RootfsFormat>> {
    let head = head(file, 2048)?;
    if head.starts_with(b"hsqs") {
        return Ok(Some(RootfsFormat::Squashfs));
    }
    if head.get(1080..1082) == Some(&[0x53, 0xEF]) {
        return Ok(Some(RootfsFormat::Ext4));
    }
    Ok(None)
}

fn head(file: &mut File, bytes: u64) -> Result<Vec<u8>> {
    file.seek(SeekFrom::Start(0))?;
    let mut head = Vec::new();
    file.take(bytes).read_to_end(&mut head)?;
    Ok(head)
}

//! SSH certificate access to a machine.
//!
//! The control plane holds a user CA and mints short-lived certificates whose
//! principal names one machine. `hearth-host` writes the CA public key and the
//! machine's principals into the guest, so sshd accepts exactly those
//! certificates. The values end up in sshd configuration files, so they are
//! validated strictly: one line, known key types, no separators.

use serde::{Deserialize, Serialize};

use crate::{Result, bail};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CertAccess {
    /// OpenSSH public key line of the user CA, e.g. `ssh-ed25519 AAAA… hearth-user-ca`.
    pub user_ca: String,
    /// Certificate principals allowed to log in as root, e.g. `m-0123456789ab`.
    pub principals: Vec<String>,
}

pub const MAX_PRINCIPALS: usize = 16;
const MAX_KEY_LEN: usize = 8192;
const KEY_TYPES: &[&str] = &[
    "ssh-ed25519",
    "sk-ssh-ed25519@openssh.com",
    "ecdsa-sha2-nistp256",
    "ecdsa-sha2-nistp384",
    "ecdsa-sha2-nistp521",
    "sk-ecdsa-sha2-nistp256@openssh.com",
    "ssh-rsa",
];

impl CertAccess {
    pub fn validate(&self) -> Result<()> {
        validate_public_key(&self.user_ca)?;
        if self.principals.is_empty() || self.principals.len() > MAX_PRINCIPALS {
            bail!("between 1 and {MAX_PRINCIPALS} principals are required");
        }
        for principal in &self.principals {
            validate_principal(principal)?;
        }
        Ok(())
    }

    /// The CA key line as written to the guest: type and key, comment dropped.
    pub fn ca_line(&self) -> String {
        let mut fields = self.user_ca.split_whitespace();
        let kind = fields.next().unwrap_or_default();
        let key = fields.next().unwrap_or_default();
        format!("{kind} {key}")
    }
}

fn validate_public_key(line: &str) -> Result<()> {
    if line.len() > MAX_KEY_LEN || line.chars().any(|c| c.is_control()) {
        bail!("user CA must be a single-line OpenSSH public key");
    }
    let mut fields = line.split_whitespace();
    let (Some(kind), Some(key)) = (fields.next(), fields.next()) else {
        bail!("user CA must look like `<type> <base64> [comment]`");
    };
    if !KEY_TYPES.contains(&kind) {
        bail!("user CA key type {kind:?} is not supported");
    }
    let base64 = key
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'+' || b == b'/' || b == b'=');
    if key.len() < 16 || !base64 {
        bail!("user CA key material is not base64");
    }
    Ok(())
}

fn validate_principal(principal: &str) -> Result<()> {
    let ok = !principal.is_empty()
        && principal.len() <= 64
        && principal
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'@'));
    if !ok {
        bail!("invalid principal {principal:?}: use 1-64 of A-Z, a-z, 0-9, '-', '_', '.', '@'");
    }
    Ok(())
}

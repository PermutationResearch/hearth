//! The SSH user certificate authority.
//!
//! Machines trust this CA's public key for each person's own account: the
//! account's principals file, written by `hearth-host` at every start, names
//! one principal, `<machine>.<login>`, and root has none. The control plane
//! signs a person's public key for one machine at a time, valid for five
//! minutes, after [`crate::authz`] allows `machine.ssh`. Signing is done by OpenSSH's own
//! `ssh-keygen -s`; the private key is a 0600 file beside the control plane's
//! other state, never in the database.

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use tokio::process::Command;

use crate::secret::random_token;
use crate::{Error, Result};

/// One minute backdated for clock skew, five minutes ahead. OpenSSH checks
/// validity at login only, so an open session outlives its certificate.
pub const VALIDITY: &str = "-1m:+5m";
pub const VALID_BEFORE_SECS: i64 = 5 * 60;
pub const VALID_AFTER_SECS: i64 = -60;

/// Managed guests enter the root-owned login dispatcher before shell startup;
/// it recognizes SSH_ORIGINAL_COMMAND (and this marker for empty shell requests)
/// and applies no_new_privs with a clean environment before executing the command.
/// The body also works with ordinary Bash test sshd accounts, but does not by
/// itself protect their pre-command shell startup. Never use SHELL: on a managed
/// guest it names the dispatcher, and could otherwise select an untrusted shell.
pub const AGENT_FORCE_COMMAND: &str = "# hearth-agent\ntest -n \"$SSH_ORIGINAL_COMMAND\" && exec /usr/bin/setpriv --no-new-privs -- /usr/bin/env -i HOME=\"$HOME\" USER=\"$USER\" LOGNAME=\"$LOGNAME\" SHELL=/bin/bash PATH=/usr/local/bin:/usr/bin:/bin /bin/bash --noprofile --norc -c \"$SSH_ORIGINAL_COMMAND\"";

const KEY_TYPES: &[&str] = &[
    "ssh-ed25519",
    "sk-ssh-ed25519@openssh.com",
    "ecdsa-sha2-nistp256",
    "ecdsa-sha2-nistp384",
    "ecdsa-sha2-nistp521",
    "sk-ecdsa-sha2-nistp256@openssh.com",
    "ssh-rsa",
];

pub struct SshCa {
    key: PathBuf,
    public: String,
}

pub struct Signed {
    pub certificate: String,
    pub fingerprint: String,
}

impl SshCa {
    /// Load the CA at `key`, creating it on first use.
    pub fn ensure(key: &Path) -> Result<SshCa> {
        let public = key.with_extension("pub");
        if let Some(dir) = key.parent() {
            std::fs::create_dir_all(dir)?;
        }
        // Two processes starting together create one CA, not two halves.
        let lock = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(key.with_extension("lock"))?;
        lock.lock()?;
        if !key.exists() {
            let status = std::process::Command::new("ssh-keygen")
                .args([
                    "-q",
                    "-t",
                    "ed25519",
                    "-N",
                    "",
                    "-C",
                    "hearth-user-ca",
                    "-f",
                ])
                .arg(key)
                .status()?;
            if !status.success() {
                return Err(Error::Internal(format!(
                    "ssh-keygen could not create the CA ({status})"
                )));
            }
        }
        std::fs::set_permissions(key, std::fs::Permissions::from_mode(0o600))?;
        let public = std::fs::read_to_string(&public)?.trim().to_string();
        Ok(SshCa {
            key: key.to_path_buf(),
            public,
        })
    }

    /// The CA's public key line, as machines are told to trust it.
    pub fn public_key(&self) -> &str {
        &self.public
    }

    /// Sign `user_key` for one principal. `key_id` shows up in the guest's
    /// sshd log, so it names the person and the machine. `force_command`,
    /// when given, becomes the certificate's `force-command` option, which
    /// sshd runs instead of whatever the client asks for.
    pub async fn sign(
        &self,
        user_key: &str,
        key_id: &str,
        principal: &str,
        serial: u64,
        force_command: Option<&str>,
    ) -> Result<Signed> {
        validate_user_key(user_key)?;
        let dir = std::env::temp_dir().join(format!("hearth-sign-{}", random_token(12)?));
        std::fs::create_dir(&dir)?;
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700))?;
        let result = self
            .sign_in(&dir, user_key, key_id, principal, serial, force_command)
            .await;
        let _ = std::fs::remove_dir_all(&dir);
        result
    }

    async fn sign_in(
        &self,
        dir: &Path,
        user_key: &str,
        key_id: &str,
        principal: &str,
        serial: u64,
        force_command: Option<&str>,
    ) -> Result<Signed> {
        let user = dir.join("user.pub");
        tokio::fs::write(&user, format!("{}\n", user_key.trim())).await?;
        let mut keygen = Command::new("ssh-keygen");
        keygen.arg("-q").arg("-s").arg(&self.key).args([
            "-I",
            key_id,
            "-n",
            principal,
            "-V",
            VALIDITY,
            "-z",
            &serial.to_string(),
        ]);
        if let Some(command) = force_command {
            // Agents need no user rc, PTY, forwarding, or other extensions.
            keygen.arg("-O").arg("clear");
            keygen.arg("-O").arg(format!("force-command={command}"));
        }
        let out = keygen.arg(&user).output().await?;
        if !out.status.success() {
            return Err(Error::Internal(format!(
                "ssh-keygen -s failed: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            )));
        }
        let certificate = tokio::fs::read_to_string(dir.join("user-cert.pub"))
            .await?
            .trim()
            .to_string();
        let fp = Command::new("ssh-keygen")
            .arg("-l")
            .arg("-f")
            .arg(&user)
            .output()
            .await?;
        let fingerprint = String::from_utf8_lossy(&fp.stdout)
            .split_whitespace()
            .nth(1)
            .unwrap_or("unknown")
            .to_string();
        Ok(Signed {
            certificate,
            fingerprint,
        })
    }
}

/// One OpenSSH public key line of a known type. The comment is allowed; it
/// is not trusted for anything.
pub fn validate_user_key(line: &str) -> Result<()> {
    let line = line.trim();
    let bad = |why: &str| Error::Invalid(format!("public_key: {why}"));
    if line.len() > 8192 || line.chars().any(|c| c.is_control()) {
        return Err(bad("must be one line"));
    }
    let mut fields = line.split_whitespace();
    let (Some(kind), Some(material)) = (fields.next(), fields.next()) else {
        return Err(bad("expected `<type> <base64> [comment]`"));
    };
    if !KEY_TYPES.contains(&kind) {
        return Err(bad(&format!("key type {kind} is not accepted")));
    }
    if material.len() < 16
        || !material
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'='))
    {
        return Err(bad("key material is not base64"));
    }
    Ok(())
}

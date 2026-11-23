//! Warfare synchronizes public-key inventory. Hardware provenance is self-reported;
//! the server never receives private keys or claims to attest Secure Enclave storage.
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use serde_json::json;
use tokio::process::Command;
use uuid::Uuid;

use crate::audit::{self, Event, Outcome};
use crate::db::GenericClient;
use crate::hostrpc::HostRpc;
use crate::principal::Principal;
use crate::secret::random_token;
use crate::service::Control;
use crate::{Error, Result};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RegisterWarfareKey {
    pub device_name: String,
    pub public_key: String,
}

#[derive(Debug, Serialize)]
pub struct WarfareKey {
    pub id: Uuid,
    pub device_name: String,
    pub public_key: String,
    pub fingerprint: String,
    pub created_at_unix: i64,
    pub revoked_at_unix: Option<i64>,
}

const COLUMNS: &str = "id, device_name, public_key, fingerprint, extract(epoch FROM created_at)::bigint, extract(epoch FROM revoked_at)::bigint";

fn key_row(row: &tokio_postgres::Row) -> WarfareKey {
    WarfareKey {
        id: row.get(0),
        device_name: row.get(1),
        public_key: row.get(2),
        fingerprint: row.get(3),
        created_at_unix: row.get(4),
        revoked_at_unix: row.get(5),
    }
}

fn person(who: &Principal) -> Result<Uuid> {
    who.user_id()
        .ok_or_else(|| Error::Denied("Warfare keys belong to a signed-in person".into()))
}

impl<R: HostRpc> Control<R> {
    pub async fn warfare_keys(&self, who: &Principal) -> Result<Vec<WarfareKey>> {
        let user = person(who)?;
        let client = self.pool.get().await?;
        Ok(client
            .query(
                &format!(
                    "SELECT {COLUMNS} FROM warfare_keys WHERE user_id = $1 ORDER BY created_at, id"
                ),
                &[&user],
            )
            .await?
            .iter()
            .map(key_row)
            .collect())
    }

    pub async fn register_warfare_key(
        &self,
        who: &Principal,
        req: RegisterWarfareKey,
    ) -> Result<WarfareKey> {
        who.require_recent_sign_in("Registering a key")?;
        let user = person(who)?;
        let name = req.device_name.trim();
        if name.is_empty() || name.chars().count() > 100 || name.chars().any(char::is_control) {
            return Err(Error::Invalid(
                "device_name must contain 1–100 visible characters".into(),
            ));
        }
        let (public, fingerprint) = canonical_key(&req.public_key).await?;
        let mut client = self.pool.get().await?;
        let tx = client.transaction().await?;
        // A duplicate never edits identity, metadata or a revoked tombstone.
        let inserted = tx.execute("INSERT INTO warfare_keys (id, user_id, device_name, public_key, fingerprint) VALUES ($1,$2,$3,$4,$5) ON CONFLICT (user_id, public_key) DO NOTHING", &[&Uuid::new_v4(), &user, &name, &public, &fingerprint]).await?;
        let row = tx
            .query_one(
                &format!("SELECT {COLUMNS} FROM warfare_keys WHERE user_id=$1 AND public_key=$2"),
                &[&user, &public],
            )
            .await?;
        let key = key_row(&row);
        if key.revoked_at_unix.is_some() {
            return Err(Error::Conflict(
                "this Warfare key was revoked; same-Mac reprovisioning requires an explicit local device-key reset (see docs/WARFARE.md)".into(),
            ));
        }
        if inserted == 1 {
            audit::record(
                &tx,
                Event {
                    actor: who,
                    action: "warfare.key.register",
                    outcome: Outcome::Ok,
                    team: None,
                    machine: None,
                    host: None,
                    detail: json!({"id": key.id, "fingerprint": key.fingerprint}),
                },
            )
            .await?;
        }
        tx.commit().await?;
        Ok(key)
    }

    pub async fn revoke_warfare_key(&self, who: &Principal, id: Uuid) -> Result<()> {
        let user = person(who)?;
        let mut client = self.pool.get().await?;
        let tx = client.transaction().await?;
        let row = tx.query_opt("SELECT revoked_at IS NOT NULL FROM warfare_keys WHERE id=$1 AND user_id=$2 FOR UPDATE", &[&id, &user]).await?.ok_or_else(|| Error::NotFound("Warfare key".into()))?;
        if !row.get::<_, bool>(0) {
            tx.execute(
                "UPDATE warfare_keys SET revoked_at=clock_timestamp() WHERE id=$1 AND user_id=$2",
                &[&id, &user],
            )
            .await?;
            audit::record(
                &tx,
                Event {
                    actor: who,
                    action: "warfare.key.revoke",
                    outcome: Outcome::Ok,
                    team: None,
                    machine: None,
                    host: None,
                    detail: json!({"id": id}),
                },
            )
            .await?;
        }
        tx.commit().await?;
        Ok(())
    }

    /// Stops subsequent certificate requests for a caller's revoked key. Existing
    /// five-minute certificates and already open SSH connections retain validity.
    pub(crate) async fn check_warfare_key(&self, who: &Principal, public_key: &str) -> Result<()> {
        if public_key.split_whitespace().next() != Some("ecdsa-sha2-nistp256") {
            return Ok(());
        }
        let user = person(who)?;
        let (public, _) = canonical_key(public_key).await?;
        let client = self.pool.get().await?;
        if client.query_opt("SELECT id FROM warfare_keys WHERE user_id=$1 AND public_key=$2 AND revoked_at IS NOT NULL", &[&user, &public]).await?.is_some() {
            return Err(Error::Denied("this Warfare key is revoked".into()));
        }
        Ok(())
    }
}

struct PublicFile(PathBuf);
impl Drop for PublicFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// OpenSSH parses and re-exports the actual key blob; labels and base64-looking
/// text alone cannot establish a valid P-256 key. Comments never affect identity.
async fn canonical_key(line: &str) -> Result<(String, String)> {
    crate::sshca::validate_user_key(line)?;
    let mut fields = line.split_whitespace();
    if fields.next() != Some("ecdsa-sha2-nistp256") {
        return Err(Error::Invalid(
            "Warfare requires an ECDSA P-256 public key".into(),
        ));
    }
    let material = fields.next().unwrap();
    let temp =
        PublicFile(std::env::temp_dir().join(format!("hearth-warfare-{}", random_token(16)?)));
    std::fs::create_dir(&temp.0)?;
    std::fs::set_permissions(&temp.0, std::fs::Permissions::from_mode(0o700))?;
    let file = temp.0.join("key.pub");
    std::fs::write(&file, format!("ecdsa-sha2-nistp256 {material}\n"))?;
    let fingerprint = Command::new("ssh-keygen")
        .args(["-l", "-E", "sha256", "-f"])
        .arg(&file)
        .output()
        .await?;
    if !fingerprint.status.success() {
        return Err(Error::Invalid(
            "public_key is not a valid ECDSA P-256 public key".into(),
        ));
    }
    let text = String::from_utf8_lossy(&fingerprint.stdout);
    let parts: Vec<_> = text.split_whitespace().collect();
    if parts.first() != Some(&"256") || parts.last() != Some(&"(ECDSA)") {
        return Err(Error::Invalid(
            "Warfare requires an ECDSA P-256 public key".into(),
        ));
    }
    let fingerprint = parts
        .get(1)
        .ok_or_else(|| Error::Internal("ssh-keygen returned no fingerprint".into()))?
        .to_string();
    let exported = Command::new("ssh-keygen")
        .args(["-e", "-m", "RFC4716", "-f"])
        .arg(&file)
        .output()
        .await?;
    if !exported.status.success() {
        return Err(Error::Invalid("public_key cannot be decoded".into()));
    }
    let blob: String = String::from_utf8_lossy(&exported.stdout)
        .lines()
        .filter(|l| {
            !l.is_empty()
                && l.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'='))
        })
        .collect();
    if blob.is_empty() {
        return Err(Error::Internal("ssh-keygen returned no public blob".into()));
    }
    Ok((format!("ecdsa-sha2-nistp256 {blob}"), fingerprint))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn open_ssh_validation_rejects_fake_or_wrong_curve_public_blobs() {
        let invalid = "ecdsa-sha2-nistp256 AAAAAAAAAAAAAAAAAAAAAAAA";
        assert!(matches!(
            canonical_key(invalid).await,
            Err(Error::Invalid(_))
        ));
        let dir = PublicFile(
            std::env::temp_dir().join(format!("hearth-warfare-test-{}", random_token(16).unwrap())),
        );
        std::fs::create_dir(&dir.0).unwrap();
        let key = dir.0.join("wrong-curve");
        assert!(
            Command::new("ssh-keygen")
                .args(["-q", "-t", "ecdsa", "-b", "384", "-N", "", "-f"])
                .arg(&key)
                .status()
                .await
                .unwrap()
                .success()
        );
        let public = std::fs::read_to_string(key.with_extension("pub")).unwrap();
        let spoof = public.replacen("ecdsa-sha2-nistp384", "ecdsa-sha2-nistp256", 1);
        assert!(matches!(
            canonical_key(&spoof).await,
            Err(Error::Invalid(_))
        ));
        assert!(matches!(
            canonical_key(&public).await,
            Err(Error::Invalid(_))
        ));
    }

    #[tokio::test]
    async fn open_ssh_export_canonicalizes_comment_variants() {
        let dir = PublicFile(
            std::env::temp_dir().join(format!("hearth-warfare-test-{}", random_token(16).unwrap())),
        );
        std::fs::create_dir(&dir.0).unwrap();
        let key = dir.0.join("key");
        assert!(
            Command::new("ssh-keygen")
                .args(["-q", "-t", "ecdsa", "-b", "256", "-N", "", "-f"])
                .arg(&key)
                .status()
                .await
                .unwrap()
                .success()
        );
        let public = std::fs::read_to_string(key.with_extension("pub")).unwrap();
        let canonical = canonical_key(&public).await.unwrap();
        assert_eq!(
            canonical,
            canonical_key(&format!("{} different", canonical.0))
                .await
                .unwrap()
        );
        assert!(canonical.1.starts_with("SHA256:"));
    }
}

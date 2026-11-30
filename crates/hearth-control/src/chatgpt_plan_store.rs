//! Protected local records for separately authorized ChatGPT accounts.
//!
//! Callers must derive `person` from the authenticated Hearth principal.
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::chatgpt_plan_auth::PlanGrant;
use crate::db::GenericClient;
use crate::{Error, Result};

/// A private local directory controlled by the Hearth process.
pub struct PlanStore {
    root: PathBuf,
}

/// Secrets never implement Debug and must not enter the thread journal.
#[derive(Serialize, Deserialize)]
pub(crate) struct StoredPlan {
    pub(crate) person: Uuid,
    pub(crate) account: Uuid,
    pub(crate) issuer: String,
    pub(crate) subject: String,
    #[serde(default)]
    pub(crate) email: Option<String>,
    pub(crate) client_id: String,
    pub(crate) access_token: String,
    pub(crate) refresh_token: String,
    pub(crate) id_token: String,
    pub(crate) expires_at: u64,
}

#[derive(Deserialize)]
struct RefreshReply {
    access_token: String,
    refresh_token: String,
    expires_in: u64,
    token_type: String,
    scope: Option<String>,
}

impl PlanStore {
    /// The existing store directory must be private and owned by this process user.
    pub fn open(root: &Path) -> Result<Self> {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        let metadata = fs::symlink_metadata(root)
            .map_err(|_| Error::Invalid("ChatGPT plan store cannot be read".into()))?;
        if !metadata.file_type().is_dir()
            || metadata.permissions().mode() & 0o077 != 0
            || metadata.uid() != rustix::process::getuid().as_raw()
        {
            return Err(Error::Invalid(
                "ChatGPT plan store must be a private owned directory".into(),
            ));
        }
        Ok(Self {
            root: root.to_owned(),
        })
    }

    /// Save a verified grant for an authenticated person and a separate account.
    pub(crate) async fn save(
        &self,
        pool: &deadpool_postgres::Pool,
        person: Uuid,
        account: Uuid,
        grant: PlanGrant,
    ) -> Result<()> {
        let mut client = pool.get().await?;
        let transaction = client.transaction().await?;
        let lock = format!("hearth/chatgpt-plan/{person}/{account}");
        transaction
            .query_one(
                "SELECT pg_advisory_xact_lock(hashtextextended($1, 0))",
                &[&lock],
            )
            .await?;
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|_| Error::Internal("system clock is invalid".into()))?
            .as_secs();
        let record = StoredPlan {
            person,
            account,
            issuer: grant.identity.issuer,
            subject: grant.identity.subject,
            email: grant.identity.email,
            client_id: grant.client_id,
            access_token: grant.access_token,
            refresh_token: grant.refresh_token,
            id_token: grant.id_token,
            expires_at: now
                .checked_add(grant.expires_in)
                .ok_or_else(|| Error::Invalid("ChatGPT token expiry is invalid".into()))?,
        };
        self.write(&record)?;
        transaction.commit().await?;
        Ok(())
    }

    fn path(&self, person: Uuid, account: Uuid) -> PathBuf {
        self.root.join(format!("{person}-{account}.json"))
    }

    fn write(&self, record: &StoredPlan) -> Result<()> {
        use std::os::unix::fs::OpenOptionsExt;
        let bytes = serde_json::to_vec(record)
            .map_err(|_| Error::Internal("cannot encode plan credential".into()))?;
        let temporary = self.root.join(format!(".{}.tmp", Uuid::new_v4()));
        let result = (|| {
            let mut file = OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&temporary)
                .map_err(|_| Error::Internal("cannot create plan credential".into()))?;
            file.write_all(&bytes)
                .and_then(|()| file.sync_all())
                .map_err(|_| Error::Internal("cannot write plan credential".into()))?;
            fs::rename(&temporary, self.path(record.person, record.account))
                .map_err(|_| Error::Internal("cannot save plan credential".into()))?;
            fs::File::open(&self.root)
                .and_then(|dir| dir.sync_all())
                .map_err(|_| Error::Internal("cannot sync plan credential directory".into()))?;
            Ok(())
        })();
        if result.is_err() {
            let _ = fs::remove_file(temporary);
        }
        result
    }

    /// Read only the account belonging to the specified authenticated person.
    pub(crate) fn load(&self, person: Uuid, account: Uuid) -> Result<StoredPlan> {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        let path = self.path(person, account);
        let metadata = fs::symlink_metadata(&path)
            .map_err(|_| Error::Denied("ChatGPT account is not connected".into()))?;
        if !metadata.file_type().is_file()
            || metadata.permissions().mode() & 0o077 != 0
            || metadata.uid() != rustix::process::getuid().as_raw()
            || metadata.len() > 256 * 1024
        {
            return Err(Error::Denied(
                "ChatGPT account credential is not protected".into(),
            ));
        }
        let bytes =
            fs::read(path).map_err(|_| Error::Denied("ChatGPT account cannot be read".into()))?;
        let record: StoredPlan = serde_json::from_slice(&bytes)
            .map_err(|_| Error::Denied("ChatGPT account credential is invalid".into()))?;
        if record.person != person
            || record.account != account
            || record.issuer != "https://auth.openai.com"
        {
            return Err(Error::Denied(
                "ChatGPT account belongs to another person".into(),
            ));
        }
        Ok(record)
    }

    pub(crate) fn binding(&self, person: Uuid, account: Uuid) -> Result<String> {
        let record = self.load(person, account)?;
        if record.access_token.is_empty() || record.refresh_token.is_empty() {
            return Err(Error::Denied("ChatGPT account is not connected".into()));
        }
        Ok(crate::secret::sha256_hex(
            &serde_json::json!({
                "person": person, "account": account, "issuer": record.issuer,
                "subject": record.subject, "client_id": record.client_id,
            })
            .to_string(),
        ))
    }

    pub(crate) fn registration(
        &self,
        person: Uuid,
        account: Uuid,
    ) -> Result<Option<(String, String)>> {
        match fs::symlink_metadata(self.path(person, account)) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(_) => Err(Error::Denied("ChatGPT account cannot be read".into())),
            Ok(_) => {
                let record = self.load(person, account)?;
                Ok(Some((record.client_id, record.subject)))
            }
        }
    }

    /// Obtain this person's token, serializing rotating refreshes through Hearth's database.
    pub(crate) async fn access_token(
        &self,
        pool: &deadpool_postgres::Pool,
        person: Uuid,
        account: Uuid,
    ) -> Result<String> {
        let mut client = pool.get().await?;
        let transaction = client.transaction().await?;
        let lock = format!("hearth/chatgpt-plan/{person}/{account}");
        transaction
            .query_one(
                "SELECT pg_advisory_xact_lock(hashtextextended($1, 0))",
                &[&lock],
            )
            .await?;
        let mut record = self.load(person, account)?;
        if record.access_token.is_empty() || record.refresh_token.is_empty() {
            return Err(Error::Denied("ChatGPT account is not connected".into()));
        }
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|_| Error::Internal("system clock is invalid".into()))?
            .as_secs();
        if record.expires_at <= now.saturating_add(60) {
            crate::tls::install_provider();
            let client = reqwest::Client::builder()
                .no_proxy()
                .redirect(reqwest::redirect::Policy::none())
                .timeout(std::time::Duration::from_secs(20))
                .build()
                .map_err(|_| Error::Internal("ChatGPT refresh client could not start".into()))?;
            let response = client
                .post("https://auth.openai.com/api/accounts/oauth/token")
                .form(&[
                    ("grant_type", "refresh_token"),
                    ("client_id", record.client_id.as_str()),
                    ("refresh_token", record.refresh_token.as_str()),
                    ("resource", "https://api.openai.com/v1"),
                ])
                .send()
                .await
                .map_err(|_| Error::Host("ChatGPT refresh failed; reconnect if needed".into()))?;
            if !response.status().is_success() {
                let body = crate::chatgpt_plan_auth::bounded_body(response).await?;
                if terminal_refresh_error(&body) {
                    record.access_token.clear();
                    record.refresh_token.clear();
                    record.id_token.clear();
                    record.expires_at = 0;
                    self.write(&record)?;
                    transaction.commit().await?;
                    return Err(Error::Denied(
                        "ChatGPT plan connection expired; reconnect your account".into(),
                    ));
                }
                return Err(Error::Host(
                    "ChatGPT plan refresh is temporarily unavailable".into(),
                ));
            }
            let reply = crate::chatgpt_plan_auth::bounded(response).await?;
            apply_refresh(&mut record, &reply, now)?;
            self.write(&record)?;
        }
        let access_token = record.access_token;
        transaction.commit().await?;
        Ok(access_token)
    }

    /// Revoke the renewable session when possible, then clear local secrets.
    pub(crate) async fn disconnect(
        &self,
        pool: &deadpool_postgres::Pool,
        person: Uuid,
        account: Uuid,
    ) -> Result<bool> {
        let mut database = pool.get().await?;
        let transaction = database.transaction().await?;
        let lock = format!("hearth/chatgpt-plan/{person}/{account}");
        transaction
            .query_one(
                "SELECT pg_advisory_xact_lock(hashtextextended($1, 0))",
                &[&lock],
            )
            .await?;
        let mut record = self.load(person, account)?;
        crate::tls::install_provider();
        let client = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(std::time::Duration::from_secs(20))
            .build()
            .map_err(|_| Error::Internal("ChatGPT sign-out client could not start".into()))?;
        let revoked = match client
            .get("https://auth.openai.com/.well-known/openid-configuration")
            .send()
            .await
        {
            Ok(response) => match crate::chatgpt_plan_auth::bounded(response).await {
                Ok(bytes) => match serde_json::from_slice::<serde_json::Value>(&bytes)
                    .ok()
                    .and_then(|v| v["revocation_endpoint"].as_str().map(str::to_owned))
                    .and_then(|value| url::Url::parse(&value).ok())
                {
                    Some(url)
                        if url.scheme() == "https"
                            && url.host_str() == Some("auth.openai.com")
                            && url.username().is_empty()
                            && url.password().is_none()
                            && url.query().is_none()
                            && url.fragment().is_none() =>
                    {
                        client
                            .post(url)
                            .form(&[
                                ("token", record.refresh_token.as_str()),
                                ("token_type_hint", "refresh_token"),
                                ("client_id", record.client_id.as_str()),
                            ])
                            .send()
                            .await
                            .is_ok_and(|r| r.status() == reqwest::StatusCode::OK)
                    }
                    _ => false,
                },
                Err(_) => false,
            },
            Err(_) => false,
        };
        record.access_token.clear();
        record.refresh_token.clear();
        record.id_token.clear();
        record.expires_at = 0;
        self.write(&record)?;
        transaction.commit().await?;
        Ok(revoked)
    }
}

fn terminal_refresh_error(body: &[u8]) -> bool {
    let Ok(value) = serde_json::from_slice::<serde_json::Value>(body) else {
        return false;
    };
    let code = value["error"]
        .as_str()
        .or_else(|| value["error"]["code"].as_str());
    matches!(
        code,
        Some(
            "invalid_grant"
                | "invalid_refresh_token"
                | "token_expired"
                | "refresh_token_expired"
                | "refresh_token_invalidated"
                | "refresh_token_reused"
        )
    )
}

fn apply_refresh(record: &mut StoredPlan, body: &[u8], now: u64) -> Result<()> {
    let reply: RefreshReply = serde_json::from_slice(body)
        .map_err(|_| Error::Denied("invalid ChatGPT refresh response".into()))?;
    if reply.access_token.is_empty()
        || reply.refresh_token.is_empty()
        || reply.expires_in == 0
        || !reply.token_type.eq_ignore_ascii_case("bearer")
        || reply.scope.as_ref().is_some_and(|s| {
            !s.split_whitespace()
                .any(|s| s == "chatgpt.tokens.use.direct")
        })
    {
        return Err(Error::Denied(
            "ChatGPT plan access is no longer granted".into(),
        ));
    }
    let expires_at = now
        .checked_add(reply.expires_in)
        .ok_or_else(|| Error::Denied("invalid ChatGPT token expiry".into()))?;
    record.access_token = reply.access_token;
    record.refresh_token = reply.refresh_token;
    record.expires_at = expires_at;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    // The trait, not tokio-postgres' inherent method: it prepares once and
    // keeps the statement (clippy.toml disallows the inherent one).
    use crate::db::GenericClient;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn private_store_separates_people_and_accounts() {
        let root = std::env::temp_dir().join(format!("hearth-plan-test-{}", Uuid::new_v4()));
        fs::create_dir(&root).unwrap();
        fs::set_permissions(&root, fs::Permissions::from_mode(0o700)).unwrap();
        let store = PlanStore::open(&root).unwrap();
        let person = Uuid::new_v4();
        let account = Uuid::new_v4();
        let record = StoredPlan {
            person,
            account,
            issuer: "https://auth.openai.com".into(),
            subject: "subject".into(),
            email: None,
            client_id: "client".into(),
            access_token: "test-access".into(),
            refresh_token: "test-refresh".into(),
            id_token: "test-id".into(),
            expires_at: 42,
        };
        store.write(&record).unwrap();
        assert_eq!(store.load(person, account).unwrap().subject, "subject");
        assert!(store.load(Uuid::new_v4(), account).is_err());
        assert!(store.load(person, Uuid::new_v4()).is_err());
        let other = Uuid::new_v4();
        fs::copy(store.path(person, account), store.path(other, account)).unwrap();
        assert!(
            store.load(other, account).is_err(),
            "a copied credential remains bound to its original person"
        );
        assert_eq!(
            fs::metadata(store.path(person, account))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
        fs::set_permissions(
            store.path(person, account),
            fs::Permissions::from_mode(0o644),
        )
        .unwrap();
        assert!(store.load(person, account).is_err());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn refresh_replaces_both_tokens_only_after_permission_validation() {
        let mut record = StoredPlan {
            person: Uuid::new_v4(),
            account: Uuid::new_v4(),
            issuer: "https://auth.openai.com".into(),
            subject: "subject".into(),
            email: None,
            client_id: "client".into(),
            access_token: "old-access".into(),
            refresh_token: "old-refresh".into(),
            id_token: "id".into(),
            expires_at: 1,
        };
        let denied = br#"{"access_token":"new","refresh_token":"new-refresh","expires_in":100,"token_type":"Bearer","scope":"openid"}"#;
        assert!(apply_refresh(&mut record, denied, 10).is_err());
        assert_eq!(record.access_token, "old-access");
        assert_eq!(record.refresh_token, "old-refresh");
        let granted = br#"{"access_token":"new","refresh_token":"new-refresh","expires_in":100,"token_type":"Bearer"}"#;
        apply_refresh(&mut record, granted, 10).unwrap();
        assert_eq!(record.access_token, "new");
        assert_eq!(record.refresh_token, "new-refresh");
        assert_eq!(record.expires_at, 110);
    }

    #[test]
    fn refresh_only_clears_credentials_for_confirmed_terminal_errors() {
        assert!(terminal_refresh_error(br#"{"error":"invalid_grant"}"#));
        assert!(terminal_refresh_error(
            br#"{"error":{"code":"refresh_token_reused"}}"#
        ));
        assert!(!terminal_refresh_error(
            br#"{"error":"temporarily_unavailable"}"#
        ));
        assert!(!terminal_refresh_error(b"not json"));
    }

    #[tokio::test]
    #[ignore = "requires HEARTH_TEST_DATABASE_URL"]
    async fn token_reads_wait_for_the_person_account_refresh_lock() {
        let root = std::env::temp_dir().join(format!("hearth-plan-lock-{}", Uuid::new_v4()));
        fs::create_dir(&root).unwrap();
        fs::set_permissions(&root, fs::Permissions::from_mode(0o700)).unwrap();
        let store = std::sync::Arc::new(PlanStore::open(&root).unwrap());
        let person = Uuid::new_v4();
        let account = Uuid::new_v4();
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs();
        store
            .write(&StoredPlan {
                person,
                account,
                issuer: "https://auth.openai.com".into(),
                subject: "subject".into(),
                email: None,
                client_id: "client".into(),
                access_token: "test-access".into(),
                refresh_token: "test-refresh".into(),
                id_token: "test-id".into(),
                expires_at: now + 3600,
            })
            .unwrap();
        let pool = crate::db::pool(&std::env::var("HEARTH_TEST_DATABASE_URL").unwrap(), 3).unwrap();
        let mut holder = pool.get().await.unwrap();
        let transaction = holder.transaction().await.unwrap();
        let lock = format!("hearth/chatgpt-plan/{person}/{account}");
        transaction
            .query_one(
                "SELECT pg_advisory_xact_lock(hashtextextended($1, 0))",
                &[&lock],
            )
            .await
            .unwrap();
        let mut pending = tokio::spawn({
            let store = store.clone();
            let pool = pool.clone();
            async move { store.access_token(&pool, person, account).await }
        });
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(200), &mut pending)
                .await
                .is_err()
        );
        transaction.commit().await.unwrap();
        assert_eq!(
            tokio::time::timeout(std::time::Duration::from_secs(5), pending)
                .await
                .unwrap()
                .unwrap()
                .unwrap(),
            "test-access"
        );
        drop(store);
        fs::remove_dir_all(root).unwrap();
    }
}

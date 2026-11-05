//! Sign-in and sessions.
//!
//! CLI login (RFC 8252, authorization code with PKCE on both legs):
//! 1. `start_login`: the CLI sends a loopback redirect URI, its state and its
//!    PKCE challenge. We remember them, pick our own state, nonce and PKCE
//!    verifier for the provider, and return the provider's authorize URL.
//! 2. `finish_login`: the provider calls back with a code. We consume the
//!    pending login (once), exchange the code, verify the ID token, record the
//!    user, and send the browser to the CLI's loopback with a one-time code.
//! 3. `redeem`: the CLI trades that code plus its PKCE verifier for a session.
//!    The code works once, for two minutes, and only with that verifier, so a
//!    code seen by another local process is useless to it.

use std::net::IpAddr;

use deadpool_postgres::Pool;
use serde::Serialize;
use serde_json::json;
use uuid::Uuid;

use crate::config::AdminRef;
use crate::db::GenericClient;
use crate::oidc::{Identity, Oidc};
use crate::principal::Principal;
use crate::secret::{constant_time_eq, is_pkce_value, pkce_challenge, random_token, sha256_hex};
use crate::{Error, Result};

pub const LOGIN_MINUTES: i32 = 10;
pub const CODE_SECONDS: i32 = 120;

/// Seam over the provider so tests can stand in for it.
pub trait IdentityProvider: Send + Sync {
    fn authorize_url(
        &self,
        state: &str,
        nonce: &str,
        code_challenge: &str,
    ) -> impl Future<Output = Result<String>> + Send;
    fn complete(
        &self,
        code: &str,
        code_verifier: &str,
        nonce: &str,
    ) -> impl Future<Output = Result<Identity>> + Send;
}

impl IdentityProvider for Oidc {
    async fn authorize_url(
        &self,
        state: &str,
        nonce: &str,
        code_challenge: &str,
    ) -> Result<String> {
        Oidc::authorize_url(self, state, nonce, code_challenge).await
    }

    async fn complete(&self, code: &str, code_verifier: &str, nonce: &str) -> Result<Identity> {
        Oidc::complete(self, code, code_verifier, nonce).await
    }
}

pub struct Auth<P: IdentityProvider> {
    pool: Pool,
    pub provider: P,
    issuer: String,
    admins: Vec<AdminRef>,
    session_hours: i32,
}

#[derive(Clone, Debug, Serialize)]
pub struct Session {
    pub token: String,
    pub expires_at_unix: i64,
    pub user_id: Uuid,
    pub email: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct Me {
    pub id: Uuid,
    pub email: Option<String>,
    pub display_name: Option<String>,
    pub instance_admin: bool,
    /// The identity provider the person signed in through.
    pub issuer: String,
}

impl<P: IdentityProvider> Auth<P> {
    pub fn new(
        pool: Pool,
        provider: P,
        issuer: &str,
        admins: Vec<AdminRef>,
        session_hours: u32,
    ) -> Self {
        Auth {
            pool,
            provider,
            // The key users are stored under: the issuer without a trailing
            // slash, as every existing row has it. Verification itself
            // compares the issuer verbatim (oidc.rs, A16).
            issuer: issuer.trim_end_matches('/').to_string(),
            admins,
            session_hours: i32::try_from(session_hours).unwrap_or(12).clamp(1, 24 * 30),
        }
    }

    /// Step 1. Returns the provider URL to send the browser to.
    pub async fn start_login(
        &self,
        cli_redirect_uri: &str,
        cli_state: &str,
        cli_code_challenge: &str,
        method: &str,
    ) -> Result<String> {
        check_loopback_redirect(cli_redirect_uri)?;
        if method != "S256" {
            return Err(Error::Invalid("code_challenge_method must be S256".into()));
        }
        if !is_pkce_value(cli_code_challenge) {
            return Err(Error::Invalid("code_challenge is not a PKCE value".into()));
        }
        if cli_state.is_empty() || cli_state.len() > 200 {
            return Err(Error::Invalid("state must be 1-200 characters".into()));
        }
        let state = random_token(32)?;
        let nonce = random_token(32)?;
        let verifier = random_token(48)?;
        let client = self.pool.get().await?;
        client
            .execute(
                "INSERT INTO login_requests
                    (state, nonce, idp_code_verifier, cli_redirect_uri, cli_state, cli_code_challenge, expires_at)
                 VALUES ($1, $2, $3, $4, $5, $6, clock_timestamp() + make_interval(mins => $7))",
                &[&state, &nonce, &verifier, &cli_redirect_uri, &cli_state, &cli_code_challenge, &LOGIN_MINUTES],
            )
            .await?;
        self.provider
            .authorize_url(&state, &nonce, &pkce_challenge(&verifier))
            .await
    }

    /// Browser sign-in, step 1. `return_to` is where the console wants to be
    /// after sign-in: a path on this site, never another site.
    pub async fn start_web_login(&self, return_to: &str) -> Result<(String, String)> {
        check_return_to(return_to)?;
        let state = random_token(32)?;
        let nonce = random_token(32)?;
        let verifier = random_token(48)?;
        let client = self.pool.get().await?;
        client
            .execute(
                "INSERT INTO login_requests (state, nonce, idp_code_verifier, kind, web_return_to, expires_at)
                 VALUES ($1, $2, $3, 'web', $4, clock_timestamp() + make_interval(mins => $5))",
                &[&state, &nonce, &verifier, &return_to, &LOGIN_MINUTES],
            )
            .await?;
        let url = self
            .provider
            .authorize_url(&state, &nonce, &pkce_challenge(&verifier))
            .await?;
        Ok((url, state))
    }

    /// Step 2. For a CLI login, returns the CLI's loopback URL with a one-time
    /// code; for a browser login, creates the web session directly.
    pub async fn finish_login(
        &self,
        state: &str,
        code: &str,
        user_agent: Option<&str>,
        browser_state: Option<&str>,
    ) -> Result<Finished> {
        let client = self.pool.get().await?;
        // Check the initiating browser before consuming the one-time login.
        // A copied callback must not sign another browser in or invalidate
        // the rightful browser's pending request. CLI logins retain PKCE.
        let pending = client.query_opt(
            "SELECT kind FROM login_requests WHERE state = $1 AND consumed_at IS NULL AND expires_at > clock_timestamp()",
            &[&state],
        ).await?.ok_or_else(|| Error::Denied("unknown, expired or already used login".into()))?;
        if pending.get::<_, String>(0) == "web"
            && !browser_state.is_some_and(|binding| constant_time_eq(binding, state))
        {
            return Err(Error::Denied(
                "this web login belongs to another browser".into(),
            ));
        }
        // A valid initiating request is consumed even if provider exchange fails.
        let row = client
            .query_opt(
                "UPDATE login_requests SET consumed_at = clock_timestamp()
                 WHERE state = $1 AND consumed_at IS NULL AND expires_at > clock_timestamp()
                 RETURNING nonce, idp_code_verifier, kind, cli_redirect_uri, cli_state,
                           cli_code_challenge, web_return_to",
                &[&state],
            )
            .await?
            .ok_or_else(|| Error::Denied("unknown, expired or already used login".into()))?;
        let (nonce, verifier, kind): (String, String, String) =
            (row.get(0), row.get(1), row.get(2));

        let identity = self.provider.complete(code, &verifier, &nonce).await?;
        if identity.issuer.trim_end_matches('/') != self.issuer {
            return Err(Error::Denied("identity from an unexpected issuer".into()));
        }
        let user = upsert_user(&client, &identity).await?;

        if kind == "web" {
            let return_to: String = row.get(6);
            let session = self
                .create_session(&client, user, SessionKind::Web, user_agent)
                .await?;
            return Ok(Finished::Web { session, return_to });
        }

        let (redirect, cli_state, challenge): (String, String, String) =
            (row.get(3), row.get(4), row.get(5));
        let login_code = random_token(32)?;
        client
            .execute(
                "INSERT INTO login_codes (code_sha256, user_id, cli_code_challenge, expires_at)
                 VALUES ($1, $2, $3, clock_timestamp() + make_interval(secs => $4))",
                &[
                    &sha256_hex(&login_code),
                    &user,
                    &challenge,
                    &f64::from(CODE_SECONDS),
                ],
            )
            .await?;
        let mut url = url::Url::parse(&redirect).map_err(|e| Error::Internal(e.to_string()))?;
        url.query_pairs_mut()
            .append_pair("code", &login_code)
            .append_pair("state", &cli_state);
        Ok(Finished::Cli {
            redirect: url.to_string(),
        })
    }

    async fn create_session(
        &self,
        client: &deadpool_postgres::Object,
        user: Uuid,
        kind: SessionKind,
        user_agent: Option<&str>,
    ) -> Result<Session> {
        let token = random_token(32)?;
        let row = client
            .query_one(
                "INSERT INTO sessions (id, user_id, token_sha256, expires_at, user_agent, kind)
                 VALUES ($1, $2, $3, clock_timestamp() + make_interval(hours => $4), $5, $6)
                 RETURNING extract(epoch FROM expires_at)::bigint,
                           (SELECT email FROM users WHERE id = $2 AND email_verified)",
                &[
                    &Uuid::new_v4(),
                    &user,
                    &sha256_hex(&token),
                    &self.session_hours,
                    &user_agent,
                    &kind.as_str(),
                ],
            )
            .await?;
        Ok(Session {
            token,
            expires_at_unix: row.get(0),
            user_id: user,
            email: row.get(1),
        })
    }

    pub fn session_seconds(&self) -> i64 {
        i64::from(self.session_hours) * 3600
    }

    /// Step 3. A one-time code plus the CLI's PKCE verifier becomes a session.
    pub async fn redeem(
        &self,
        code: &str,
        code_verifier: &str,
        user_agent: Option<&str>,
    ) -> Result<Session> {
        let client = self.pool.get().await?;
        let row = client
            .query_opt(
                "UPDATE login_codes SET used_at = clock_timestamp()
                 WHERE code_sha256 = $1 AND used_at IS NULL AND expires_at > clock_timestamp()
                 RETURNING user_id, cli_code_challenge",
                &[&sha256_hex(code)],
            )
            .await?
            .ok_or_else(|| Error::Denied("unknown, expired or already used code".into()))?;
        let (user, challenge): (Uuid, String) = (row.get(0), row.get(1));
        if !is_pkce_value(code_verifier)
            || !constant_time_eq(&pkce_challenge(code_verifier), &challenge)
        {
            return Err(Error::Denied(
                "code_verifier does not match this login".into(),
            ));
        }
        self.create_session(&client, user, SessionKind::Cli, user_agent)
            .await
    }

    /// The principal behind a session token of the given kind, or `Denied`.
    /// A CLI token is not accepted as a cookie, nor a web token as a bearer.
    pub async fn authenticate(&self, token: &str, kind: SessionKind) -> Result<Principal> {
        Ok(self.me(token, kind).await?.principal())
    }

    pub async fn me(&self, token: &str, kind: SessionKind) -> Result<Me> {
        let client = self.pool.get().await?;
        let row = client
            .query_opt(
                "SELECT u.id, CASE WHEN u.email_verified THEN u.email END, u.display_name, u.oidc_issuer, u.oidc_subject
                 FROM sessions s JOIN users u ON u.id = s.user_id
                 WHERE s.token_sha256 = $1 AND s.kind = $2
                   AND s.revoked_at IS NULL AND s.expires_at > clock_timestamp()",
                &[&sha256_hex(token), &kind.as_str()],
            )
            .await?
            .ok_or_else(|| Error::Denied("not signed in, or the session expired".into()))?;
        let (issuer, subject): (String, String) = (row.get(3), row.get(4));
        Ok(Me {
            id: row.get(0),
            email: row.get(1),
            display_name: row.get(2),
            instance_admin: issuer.trim_end_matches('/') == self.issuer
                && self.admins.iter().any(|a| a.subject == subject),
            issuer,
        })
    }

    /// Identify the exact live session authorizing a session-bound operation.
    pub async fn session_id(&self, token: &str, kind: SessionKind) -> Result<Uuid> {
        let client = self.pool.get().await?;
        let row = client
            .query_opt(
                "SELECT id FROM sessions WHERE token_sha256 = $1 AND kind = $2
               AND revoked_at IS NULL AND expires_at > clock_timestamp()",
                &[&sha256_hex(token), &kind.as_str()],
            )
            .await?
            .ok_or_else(|| Error::Denied("the session ended".into()))?;
        Ok(row.get(0))
    }

    /// The live browser session `token` stands for: its id and its person.
    /// A preview's entry code binds to it (`previews::mint_entry`).
    pub async fn web_session(&self, token: &str) -> Result<(Uuid, Principal)> {
        let client = self.pool.get().await?;
        let row = client
            .query_opt(
                "SELECT s.id, u.id, u.oidc_issuer, u.oidc_subject
                 FROM sessions s JOIN users u ON u.id = s.user_id
                 WHERE s.token_sha256 = $1 AND s.kind = 'web'
                   AND s.revoked_at IS NULL AND s.expires_at > clock_timestamp()",
                &[&sha256_hex(token)],
            )
            .await?
            .ok_or_else(|| Error::Denied("not signed in, or the session expired".into()))?;
        Ok((
            row.get(0),
            self.principal_of(row.get(1), row.get(2), row.get(3)),
        ))
    }

    /// The person whose session `session` is, while it is live: what a
    /// request carrying that session's token would be.
    pub async fn session_principal(&self, session: Uuid) -> Result<Principal> {
        let client = self.pool.get().await?;
        let row = client
            .query_opt(
                "SELECT u.id, u.oidc_issuer, u.oidc_subject
                 FROM sessions s JOIN users u ON u.id = s.user_id
                 WHERE s.id = $1 AND s.revoked_at IS NULL AND s.expires_at > clock_timestamp()",
                &[&session],
            )
            .await?
            .ok_or_else(|| Error::Denied("the session ended".into()))?;
        Ok(self.principal_of(row.get(0), row.get(1), row.get(2)))
    }

    /// A person, by id, as the principal their own sessions give: the
    /// control plane acts as them (a preview's forwarding as its starter).
    pub async fn user_principal(&self, user: Uuid) -> Result<Principal> {
        let client = self.pool.get().await?;
        let row = client
            .query_opt(
                "SELECT id, oidc_issuer, oidc_subject FROM users WHERE id = $1",
                &[&user],
            )
            .await?
            .ok_or_else(|| Error::NotFound("no such person".into()))?;
        Ok(self.principal_of(row.get(0), row.get(1), row.get(2)))
    }

    fn principal_of(&self, id: Uuid, issuer: String, subject: String) -> Principal {
        Principal::User {
            id,
            instance_admin: issuer.trim_end_matches('/') == self.issuer
                && self.admins.iter().any(|a| a.subject == subject),
        }
    }

    /// The caller's live sessions, marking the one making this request.
    pub async fn sessions(&self, user: Uuid, current_token: &str) -> Result<Vec<SessionInfo>> {
        let client = self.pool.get().await?;
        let current = sha256_hex(current_token);
        let rows = client
            .query(
                "SELECT id, kind, extract(epoch FROM created_at)::bigint,
                        extract(epoch FROM expires_at)::bigint, user_agent, token_sha256 = $2
                 FROM sessions
                 WHERE user_id = $1 AND revoked_at IS NULL AND expires_at > clock_timestamp()
                 ORDER BY created_at DESC",
                &[&user, &current],
            )
            .await?;
        Ok(rows
            .iter()
            .map(|r| SessionInfo {
                id: r.get(0),
                kind: r.get(1),
                created_at_unix: r.get(2),
                expires_at_unix: r.get(3),
                user_agent: r.get(4),
                current: r.get(5),
            })
            .collect())
    }

    /// Revoke one of the caller's own sessions. Another person's session id
    /// is "not found", the same as an unknown one.
    pub async fn revoke_session(&self, user: Uuid, id: Uuid) -> Result<()> {
        let mut client = self.pool.get().await?;
        let tx = client.transaction().await?;
        let n = tx
            .execute(
                "UPDATE sessions SET revoked_at = clock_timestamp()
                 WHERE id = $1 AND user_id = $2 AND revoked_at IS NULL",
                &[&id, &user],
            )
            .await?;
        if n == 0 {
            return Err(Error::NotFound("no such session".into()));
        }
        self.audit_session(&tx, user, json!({"revoked": id}))
            .await?;
        tx.commit().await?;
        Ok(())
    }

    /// Revoke every session of the caller's except the current one.
    pub async fn revoke_other_sessions(&self, user: Uuid, current_token: &str) -> Result<u64> {
        let mut client = self.pool.get().await?;
        let tx = client.transaction().await?;
        let n = tx
            .execute(
                "UPDATE sessions SET revoked_at = clock_timestamp()
                 WHERE user_id = $1 AND token_sha256 <> $2 AND revoked_at IS NULL",
                &[&user, &sha256_hex(current_token)],
            )
            .await?;
        self.audit_session(&tx, user, json!({"revoked_others": n}))
            .await?;
        tx.commit().await?;
        Ok(n)
    }

    async fn audit_session(
        &self,
        client: &impl GenericClient,
        user: Uuid,
        detail: serde_json::Value,
    ) -> Result<()> {
        crate::audit::record(
            client,
            crate::audit::Event {
                actor: &Principal::User {
                    id: user,
                    instance_admin: false,
                },
                action: "session.revoke",
                outcome: crate::audit::Outcome::Ok,
                team: None,
                machine: None,
                host: None,
                detail,
            },
        )
        .await
    }

    pub async fn logout(&self, token: &str) -> Result<()> {
        let client = self.pool.get().await?;
        client
            .execute(
                "UPDATE sessions SET revoked_at = clock_timestamp()
                 WHERE token_sha256 = $1 AND revoked_at IS NULL",
                &[&sha256_hex(token)],
            )
            .await?;
        Ok(())
    }
}

/// How a session was created, and so where it is accepted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SessionKind {
    /// `hearth login`: sent as `Authorization: Bearer`.
    Cli,
    /// Browser sign-in: sent as the `hearth_session` cookie, and only with
    /// a matching Origin and CSRF header on anything that changes state.
    Web,
}

impl SessionKind {
    pub fn as_str(self) -> &'static str {
        match self {
            SessionKind::Cli => "cli",
            SessionKind::Web => "web",
        }
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct SessionInfo {
    pub id: Uuid,
    pub kind: String,
    pub created_at_unix: i64,
    pub expires_at_unix: i64,
    pub user_agent: Option<String>,
    /// The session this request was made with.
    pub current: bool,
}

pub enum Finished {
    Cli { redirect: String },
    Web { session: Session, return_to: String },
}

/// The CSRF token for a web session: derived from the session secret, so it
/// needs no storage, and the hash kept in the database cannot produce it. The
/// console reads it from `/api/v1/csrf` (same origin only) and sends it back
/// as `X-Hearth-CSRF`.
pub fn csrf_token(session_token: &str) -> String {
    sha256_hex(&format!("hearth-csrf:{session_token}"))
}

/// Where a browser may be sent after sign-in: a path on this site. Refuses
/// `//host`, `/\\host` (both read as another host by browsers), schemes and
/// control characters.
pub fn check_return_to(path: &str) -> Result<()> {
    let ok = path.starts_with('/')
        && !path.starts_with("//")
        && !path.starts_with("/\\")
        && path.len() <= 2048
        && !path.chars().any(|c| c.is_control() || c == '\\');
    if ok {
        Ok(())
    } else {
        Err(Error::Invalid(format!(
            "return_to {path:?} must be a path on this site"
        )))
    }
}

impl Me {
    pub fn principal(&self) -> Principal {
        Principal::User {
            id: self.id,
            instance_admin: self.instance_admin,
        }
    }
}

async fn upsert_user(client: &deadpool_postgres::Object, identity: &Identity) -> Result<Uuid> {
    let row = client
        .query_one(
            "INSERT INTO users (id, oidc_issuer, oidc_subject, email, display_name, email_verified)
             VALUES ($1, $2, $3, $4, $5, $6)
             ON CONFLICT (oidc_issuer, oidc_subject)
             DO UPDATE SET email = EXCLUDED.email, display_name = EXCLUDED.display_name,
                           email_verified = EXCLUDED.email_verified
             RETURNING id",
            &[
                &Uuid::new_v4(),
                &identity.issuer.trim_end_matches('/'),
                &identity.subject,
                &identity.email,
                &identity.name,
                &identity.email.is_some(),
            ],
        )
        .await?;
    Ok(row.get(0))
}

/// RFC 8252 §7.3: only an IP-literal loopback over plain HTTP, any port.
pub fn check_loopback_redirect(uri: &str) -> Result<()> {
    let bad = || {
        Error::Invalid(format!(
            "redirect_uri {uri:?} must be http://127.0.0.1:<port>/… or http://[::1]:<port>/…"
        ))
    };
    let url = url::Url::parse(uri).map_err(|_| bad())?;
    let loopback = match url.host() {
        Some(url::Host::Ipv4(ip)) => IpAddr::V4(ip).is_loopback(),
        Some(url::Host::Ipv6(ip)) => IpAddr::V6(ip).is_loopback(),
        _ => false,
    };
    if url.scheme() != "http"
        || !loopback
        || url.port().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
    {
        return Err(bad());
    }
    Ok(())
}

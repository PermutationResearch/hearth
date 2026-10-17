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
use uuid::Uuid;

use crate::config::AdminRef;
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

    /// Step 2. Returns where to send the browser: the CLI's loopback.
    pub async fn finish_login(&self, state: &str, code: &str) -> Result<String> {
        let client = self.pool.get().await?;
        // Consumed whether or not the rest succeeds: a callback replays never.
        let row = client
            .query_opt(
                "UPDATE login_requests SET consumed_at = clock_timestamp()
                 WHERE state = $1 AND consumed_at IS NULL AND expires_at > clock_timestamp()
                 RETURNING nonce, idp_code_verifier, cli_redirect_uri, cli_state, cli_code_challenge",
                &[&state],
            )
            .await?
            .ok_or_else(|| Error::Denied("unknown, expired or already used login".into()))?;
        let (nonce, verifier, redirect, cli_state, challenge): (
            String,
            String,
            String,
            String,
            String,
        ) = (row.get(0), row.get(1), row.get(2), row.get(3), row.get(4));

        let identity = self.provider.complete(code, &verifier, &nonce).await?;
        if identity.issuer.trim_end_matches('/') != self.issuer {
            return Err(Error::Denied("identity from an unexpected issuer".into()));
        }
        let user = upsert_user(&client, &identity).await?;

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
        Ok(url.to_string())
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
        let token = random_token(32)?;
        let row = client
            .query_one(
                "INSERT INTO sessions (id, user_id, token_sha256, expires_at, user_agent)
                 VALUES ($1, $2, $3, clock_timestamp() + make_interval(hours => $4), $5)
                 RETURNING extract(epoch FROM expires_at)::bigint,
                           (SELECT email FROM users WHERE id = $2)",
                &[
                    &Uuid::new_v4(),
                    &user,
                    &sha256_hex(&token),
                    &self.session_hours,
                    &user_agent,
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

    /// The principal behind a bearer token, or `Denied`.
    pub async fn authenticate(&self, token: &str) -> Result<Principal> {
        Ok(self.me(token).await?.principal())
    }

    pub async fn me(&self, token: &str) -> Result<Me> {
        let client = self.pool.get().await?;
        let row = client
            .query_opt(
                "SELECT u.id, u.email, u.display_name, u.oidc_issuer, u.oidc_subject
                 FROM sessions s JOIN users u ON u.id = s.user_id
                 WHERE s.token_sha256 = $1 AND s.revoked_at IS NULL AND s.expires_at > clock_timestamp()",
                &[&sha256_hex(token)],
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
        })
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
            "INSERT INTO users (id, oidc_issuer, oidc_subject, email, display_name)
             VALUES ($1, $2, $3, $4, $5)
             ON CONFLICT (oidc_issuer, oidc_subject)
             DO UPDATE SET email = EXCLUDED.email, display_name = EXCLUDED.display_name
             RETURNING id",
            &[
                &Uuid::new_v4(),
                &identity.issuer.trim_end_matches('/'),
                &identity.subject,
                &identity.email,
                &identity.name,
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

//! Fail-closed, person-mapped admission for the experimental MCP server.

use jsonwebtoken::{Algorithm, DecodingKey};

use super::InboundVerifier;
use crate::{Error, Result};

/// Operator-pinned trust for Hearth's experimental inbound MCP authentication.
/// The feature and this configuration are both absent by default.
#[derive(Clone, Debug, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ServerConfig {
    pub authorization_issuer: String,
    pub identity_issuer: String,
    pub resource: String,
    pub scope: String,
    pub jwk_file: std::path::PathBuf,
}

/// An authenticated MCP client still receives only the mapped person's
/// ordinary machine and team permissions. It is never an instance admin.
pub struct EnterpriseMcpServer {
    pool: deadpool_postgres::Pool,
    verifier: InboundVerifier,
    key_id: String,
    required_scope: String,
}

impl EnterpriseMcpServer {
    pub fn new(
        pool: deadpool_postgres::Pool,
        config: &ServerConfig,
        oidc_issuer: &str,
        public_url: &str,
    ) -> Result<Self> {
        if config.identity_issuer != oidc_issuer {
            return Err(Error::Invalid(
                "MCP identity issuer must match the login issuer".into(),
            ));
        }
        let expected_resource = format!("{}/mcp", public_url.trim_end_matches('/'));
        if config.resource != expected_resource {
            return Err(Error::Invalid(
                "MCP resource must be the public MCP endpoint".into(),
            ));
        }
        if config.scope.is_empty()
            || config.scope.split_ascii_whitespace().count() != 1
            || config.scope.bytes().any(|b| !(0x21..=0x7e).contains(&b))
        {
            return Err(Error::Invalid(
                "MCP scope must be one printable scope token".into(),
            ));
        }
        let bytes = std::fs::read(&config.jwk_file)
            .map_err(|_| Error::Invalid("cannot read MCP verification key".into()))?;
        if bytes.len() > 16_384 {
            return Err(Error::Invalid("MCP verification key is too large".into()));
        }
        let value: serde_json::Value = serde_json::from_slice(&bytes)
            .map_err(|_| Error::Invalid("invalid MCP verification key".into()))?;
        let key_id = value
            .get("kid")
            .and_then(|v| v.as_str())
            .filter(|v| !v.is_empty() && v.len() <= 256)
            .ok_or_else(|| Error::Invalid("MCP verification key needs a key id".into()))?;
        if value.get("kty").and_then(|v| v.as_str()) != Some("EC")
            || value.get("crv").and_then(|v| v.as_str()) != Some("P-256")
            || value.get("d").is_some()
            || value
                .get("alg")
                .is_some_and(|v| v.as_str() != Some("ES256"))
            || value.get("use").is_some_and(|v| v.as_str() != Some("sig"))
        {
            return Err(Error::Invalid(
                "MCP verification key must be a public ES256 signing key".into(),
            ));
        }
        let jwk: jsonwebtoken::jwk::Jwk = serde_json::from_value(value.clone())
            .map_err(|_| Error::Invalid("invalid MCP verification key".into()))?;
        let key = DecodingKey::from_jwk(&jwk)
            .map_err(|_| Error::Invalid("invalid MCP verification key".into()))?;
        let verifier = InboundVerifier::new_authplane(
            key,
            Algorithm::ES256,
            config.authorization_issuer.clone(),
            config.identity_issuer.clone(),
            config.resource.clone(),
        )?;
        Ok(Self {
            pool,
            verifier,
            key_id: key_id.to_owned(),
            required_scope: config.scope.clone(),
        })
    }

    pub(crate) async fn authenticate(&self, token: &str) -> Result<crate::principal::Principal> {
        use crate::audit::{self, Event, Outcome};
        use crate::principal::Principal;
        use serde_json::json;
        let valid_header = jsonwebtoken::decode_header(token)
            .ok()
            .is_some_and(|header| {
                header.alg == Algorithm::ES256
                    && header.kid.as_deref() == Some(self.key_id.as_str())
            });
        let identity = valid_header
            .then(|| self.verifier.verify_claims(token, &self.required_scope))
            .transpose();
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_err(|_| Error::Internal("system clock is before the epoch".into()))?
            .as_secs();
        let client = self.pool.get().await?;
        let identity = match identity {
            Ok(Some((identity, Some(issued), expires)))
                if issued <= now
                    && expires
                        .checked_sub(issued)
                        .is_some_and(|life| (1..=300).contains(&life)) =>
            {
                Some(identity)
            }
            _ => None,
        };
        let row = if let Some(identity) = identity {
            client
                .query_opt(
                    "SELECT id FROM users WHERE oidc_issuer=$1 AND oidc_subject=$2",
                    &[
                        &identity.identity_issuer.trim_end_matches('/'),
                        &identity.subject,
                    ],
                )
                .await?
        } else {
            None
        };
        let who = row.map(|row| Principal::User {
            id: row.get(0),
            instance_admin: false,
        });
        let system = Principal::System;
        let actor = who.as_ref().unwrap_or(&system);
        audit::record(
            &client,
            Event {
                actor,
                action: "mcp.enterprise.authenticate",
                outcome: if who.is_some() {
                    Outcome::Ok
                } else {
                    Outcome::Denied
                },
                team: None,
                machine: None,
                host: None,
                detail: json!({"resource": self.verifier.resource}),
            },
        )
        .await?;
        who.ok_or_else(|| Error::Denied("MCP access token rejected".into()))
    }
}

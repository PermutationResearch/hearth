//! OpenID Connect against the operator's own provider (Kanidm, Authentik,
//! Keycloak, Dex, …): discovery, the authorization-code exchange with PKCE,
//! and ID token verification.
//!
//! An ID token is accepted only if all of these hold:
//! - its header names an allowed algorithm (RS256 or ES256; never `none` or
//!   an HMAC algorithm, which would let a public key act as a shared secret);
//! - its `kid` is in the provider's published key set (fetched again once
//!   when unknown, to follow key rotation);
//! - the signature verifies;
//! - `iss` is exactly the configured issuer;
//! - `aud` contains our client id (and `azp`, if present, is our client id);
//! - it has not expired (60 s leeway for clock skew);
//! - `nonce` matches the one this login sent.

use jsonwebtoken::jwk::JwkSet;
use jsonwebtoken::{Algorithm, DecodingKey, Validation, decode, decode_header};
use serde::Deserialize;
use tokio::sync::RwLock;

use crate::{Error, Result};

pub const ALLOWED_ALGORITHMS: &[Algorithm] = &[Algorithm::RS256, Algorithm::ES256];
pub const LEEWAY_SECS: u64 = 60;

#[derive(Clone, Debug, Deserialize)]
pub struct Discovery {
    pub issuer: String,
    pub authorization_endpoint: String,
    pub token_endpoint: String,
    pub jwks_uri: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Identity {
    pub issuer: String,
    pub subject: String,
    pub email: Option<String>,
    pub name: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum Audience {
    One(String),
    Many(Vec<String>),
}

#[derive(Debug, Deserialize)]
struct Claims {
    iss: String,
    sub: String,
    aud: Audience,
    #[serde(default)]
    azp: Option<String>,
    #[serde(default)]
    nonce: Option<String>,
    #[serde(default)]
    email: Option<String>,
    #[serde(default)]
    email_verified: Option<bool>,
    #[serde(default)]
    name: Option<String>,
}

/// Verify an ID token against a known key set. Pure: no network.
pub fn verify_id_token(
    token: &str,
    keys: &JwkSet,
    issuer: &str,
    client_id: &str,
    nonce: &str,
) -> Result<Identity> {
    let reject = |why: String| Error::Denied(format!("ID token rejected: {why}"));
    let header = decode_header(token).map_err(|e| reject(e.to_string()))?;
    if !ALLOWED_ALGORITHMS.contains(&header.alg) {
        return Err(reject(format!("algorithm {:?} is not allowed", header.alg)));
    }
    let jwk = match &header.kid {
        Some(kid) => keys.find(kid),
        None if keys.keys.len() == 1 => keys.keys.first(),
        None => None,
    }
    .ok_or_else(|| reject(format!("unknown signing key {:?}", header.kid)))?;
    let key = DecodingKey::from_jwk(jwk).map_err(|e| reject(e.to_string()))?;

    let mut validation = Validation::new(header.alg);
    validation.algorithms = vec![header.alg];
    validation.set_issuer(&[issuer]);
    validation.set_audience(&[client_id]);
    validation.leeway = LEEWAY_SECS;
    validation.validate_exp = true;
    validation.set_required_spec_claims(&["exp", "iss", "aud", "sub"]);
    let claims = decode::<Claims>(token, &key, &validation)
        .map_err(|e| reject(e.to_string()))?
        .claims;

    if claims.iss != issuer {
        return Err(reject("issuer mismatch".into()));
    }
    let audiences = match &claims.aud {
        Audience::One(a) => vec![a.as_str()],
        Audience::Many(list) => list.iter().map(String::as_str).collect(),
    };
    if !audiences.contains(&client_id) {
        return Err(reject("audience mismatch".into()));
    }
    if let Some(azp) = &claims.azp
        && azp != client_id
    {
        return Err(reject("authorized party is another client".into()));
    }
    if claims.nonce.as_deref() != Some(nonce) {
        return Err(reject("nonce does not match this login".into()));
    }
    // An unverified email is a display hint only; never let it identify.
    let email = claims.email.filter(|_| claims.email_verified == Some(true));
    Ok(Identity {
        issuer: claims.iss,
        subject: claims.sub,
        email,
        name: claims.name,
    })
}

/// The relying-party side of one provider.
pub struct Oidc {
    pub issuer: String,
    pub client_id: String,
    client_secret: String,
    /// Our callback, registered with the provider.
    pub redirect_uri: String,
    http: reqwest::Client,
    discovery: RwLock<Option<Discovery>>,
    keys: RwLock<JwkSet>,
}

impl Oidc {
    pub fn new(
        issuer: &str,
        client_id: &str,
        client_secret: &str,
        redirect_uri: &str,
    ) -> Result<Oidc> {
        crate::tls::install_provider();
        let http = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(15))
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|e| Error::Internal(format!("http client: {e}")))?;
        Ok(Oidc {
            // Verbatim: tokens carry the issuer exactly as configured (A16).
            issuer: issuer.to_string(),
            client_id: client_id.to_string(),
            client_secret: client_secret.to_string(),
            redirect_uri: redirect_uri.to_string(),
            http,
            discovery: RwLock::new(None),
            keys: RwLock::new(JwkSet { keys: Vec::new() }),
        })
    }

    pub async fn discovery(&self) -> Result<Discovery> {
        if let Some(d) = self.discovery.read().await.clone() {
            return Ok(d);
        }
        // Only the URL drops a trailing slash, so it is not doubled.
        let url = format!(
            "{}/.well-known/openid-configuration",
            self.issuer.trim_end_matches('/')
        );
        let d: Discovery = self.get_json(&url).await?;
        if d.issuer != self.issuer {
            return Err(Error::Internal(format!(
                "provider says its issuer is {}, configured {}; configure it exactly as the provider states it",
                d.issuer, self.issuer
            )));
        }
        *self.discovery.write().await = Some(d.clone());
        Ok(d)
    }

    pub async fn authorize_url(
        &self,
        state: &str,
        nonce: &str,
        code_challenge: &str,
    ) -> Result<String> {
        let d = self.discovery().await?;
        let mut url = url::Url::parse(&d.authorization_endpoint)
            .map_err(|e| Error::Internal(format!("authorization_endpoint: {e}")))?;
        url.query_pairs_mut()
            .append_pair("response_type", "code")
            .append_pair("client_id", &self.client_id)
            .append_pair("redirect_uri", &self.redirect_uri)
            .append_pair("scope", "openid email profile")
            .append_pair("state", state)
            .append_pair("nonce", nonce)
            .append_pair("code_challenge", code_challenge)
            .append_pair("code_challenge_method", "S256");
        Ok(url.to_string())
    }

    /// Exchange an authorization code and verify the returned ID token.
    pub async fn complete(&self, code: &str, code_verifier: &str, nonce: &str) -> Result<Identity> {
        let d = self.discovery().await?;
        let response = self
            .http
            .post(&d.token_endpoint)
            .basic_auth(&self.client_id, Some(&self.client_secret))
            .form(&[
                ("grant_type", "authorization_code"),
                ("code", code),
                ("redirect_uri", &self.redirect_uri),
                ("code_verifier", code_verifier),
            ])
            .send()
            .await
            .map_err(|e| Error::Host(format!("token endpoint: {e}")))?;
        let status = response.status();
        let body: serde_json::Value = response
            .json()
            .await
            .map_err(|e| Error::Host(format!("token endpoint reply: {e}")))?;
        if !status.is_success() {
            return Err(Error::Denied(format!("provider refused the code: {body}")));
        }
        let token = body
            .get("id_token")
            .and_then(|v| v.as_str())
            .ok_or_else(|| Error::Denied("provider returned no ID token".into()))?;
        self.verify(token, nonce).await
    }

    pub async fn verify(&self, token: &str, nonce: &str) -> Result<Identity> {
        let kid = decode_header(token).ok().and_then(|h| h.kid);
        let known = {
            let keys = self.keys.read().await;
            kid.as_deref().is_some_and(|k| keys.find(k).is_some())
        };
        if !known {
            self.refresh_keys().await?;
        }
        let keys = self.keys.read().await;
        verify_id_token(token, &keys, &self.issuer, &self.client_id, nonce)
    }

    async fn refresh_keys(&self) -> Result<()> {
        let d = self.discovery().await?;
        let keys: JwkSet = self.get_json(&d.jwks_uri).await?;
        *self.keys.write().await = keys;
        Ok(())
    }

    async fn get_json<T: serde::de::DeserializeOwned>(&self, url: &str) -> Result<T> {
        let response = self
            .http
            .get(url)
            .send()
            .await
            .map_err(|e| Error::Host(format!("{url}: {e}")))?;
        if !response.status().is_success() {
            return Err(Error::Host(format!("{url}: HTTP {}", response.status())));
        }
        response
            .json()
            .await
            .map_err(|e| Error::Host(format!("{url}: {e}")))
    }
}

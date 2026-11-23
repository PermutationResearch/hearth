//! OAuth sign-in boundary for a person's ChatGPT plan.
//!
//! This module does not store credentials or connect them to model routes.
use std::time::{Duration, Instant};

use jsonwebtoken::jwk::JwkSet;
use serde::Deserialize;
use url::Url;

use crate::secret::{constant_time_eq, pkce_challenge, random_token};
use crate::{Error, Result};

const ISSUER: &str = "https://auth.openai.com";
const AUTHORIZE: &str = "https://auth.openai.com/api/accounts/authorize";
const TOKEN: &str = "https://auth.openai.com/api/accounts/oauth/token";
const JWKS: &str = "https://auth.openai.com/.well-known/jwks.json";
const RESOURCE: &str = "https://api.openai.com/v1";
const SCOPE: &str = "openid profile email offline_access resource.invoke chatgpt.tokens.use.direct";

/// A one-use sign-in attempt. Its verifier, nonce and state must not be logged.
pub struct PendingLogin {
    state: String,
    nonce: String,
    verifier: String,
    redirect: Url,
    deadline: Instant,
    previous: Option<(String, String)>,
}

/// The inputs to one code exchange. Values must not be logged.
pub struct CodeExchange {
    code: String,
    client_id: String,
    nonce: String,
    verifier: String,
    redirect: Url,
    expected_subject: Option<String>,
}

/// Credentials from a verified sign-in. Keep these in protected storage.
pub struct PlanGrant {
    pub(crate) identity: crate::oidc::Identity,
    pub(crate) client_id: String,
    pub(crate) access_token: String,
    pub(crate) refresh_token: String,
    pub(crate) id_token: String,
    pub(crate) expires_in: u64,
}

#[derive(Deserialize)]
struct TokenReply {
    access_token: String,
    refresh_token: String,
    id_token: String,
    token_type: String,
    expires_in: u64,
    scope: String,
}

impl PendingLogin {
    pub(crate) fn expired(&self) -> bool {
        Instant::now() > self.deadline
    }
    /// Start a new public-client registration using a stable host UUID.
    pub fn new(host: uuid::Uuid, redirect: &str) -> Result<(Self, Url)> {
        Self::with_previous(host, redirect, None)
    }

    pub(crate) fn with_previous(
        host: uuid::Uuid,
        redirect: &str,
        previous: Option<(String, String)>,
    ) -> Result<(Self, Url)> {
        let redirect =
            Url::parse(redirect).map_err(|_| Error::Invalid("invalid callback".into()))?;
        if redirect.scheme() != "http"
            || redirect.host_str() != Some("127.0.0.1")
            || redirect.port().is_none()
            || redirect.path() != "/auth/callback"
            || !redirect.username().is_empty()
            || redirect.password().is_some()
            || redirect.query().is_some()
            || redirect.fragment().is_some()
        {
            return Err(Error::Invalid(
                "callback must be a loopback /auth/callback URL".into(),
            ));
        }
        let state = random_token(32)?;
        let nonce = random_token(32)?;
        let verifier = random_token(48)?;
        let mut url = Url::parse(AUTHORIZE).expect("constant URL");
        let mut pairs = url.query_pairs_mut();
        pairs.append_pair(
            "client_id",
            previous
                .as_ref()
                .map_or("dynamic_agent_client", |v| v.0.as_str()),
        );
        if previous.is_none() {
            pairs.append_pair("agent_name_hint", "Hearth");
        } else {
            pairs.append_pair("prompt", "consent");
        }
        pairs
            .append_pair("ext_agent_host_id", &format!("urn:uuid:{host}"))
            .append_pair("response_type", "code")
            .append_pair("redirect_uri", redirect.as_str())
            .append_pair("scope", SCOPE)
            .append_pair("resource", RESOURCE)
            .append_pair("state", &state)
            .append_pair("nonce", &nonce)
            .append_pair("code_challenge_method", "S256")
            .append_pair("code_challenge", &pkce_challenge(&verifier));
        drop(pairs);
        Ok((
            Self {
                state,
                nonce,
                verifier,
                redirect,
                deadline: Instant::now() + Duration::from_secs(300),
                previous,
            },
            url,
        ))
    }

    /// Consume the attempt after checking its exact callback and state.
    pub fn accept(self, callback: &str) -> Result<CodeExchange> {
        let url = Url::parse(callback).map_err(|_| Error::Denied("invalid callback".into()))?;
        if Instant::now() > self.deadline
            || url.origin() != self.redirect.origin()
            || url.path() != self.redirect.path()
            || url.fragment().is_some()
        {
            return Err(Error::Denied("callback is invalid or expired".into()));
        }
        let mut state = None;
        let mut code = None;
        let mut client_id = None;
        let mut oauth_error = None;
        for (key, value) in url.query_pairs() {
            let target = match key.as_ref() {
                "state" => &mut state,
                "code" => &mut code,
                "client_id" => &mut client_id,
                "error" => &mut oauth_error,
                _ => continue,
            };
            if target.replace(value.into_owned()).is_some() {
                return Err(Error::Denied("duplicate callback parameter".into()));
            }
        }
        if !state
            .as_deref()
            .is_some_and(|s| constant_time_eq(s, &self.state))
            || oauth_error.is_some()
        {
            return Err(Error::Denied(
                "ChatGPT authorization was declined or invalid".into(),
            ));
        }
        let code = code
            .filter(|s| !s.is_empty() && s.len() <= 8192)
            .ok_or_else(|| Error::Denied("ChatGPT returned no authorization code".into()))?;
        if let Some((expected, _)) = &self.previous {
            if client_id.as_ref().is_some_and(|v| v != expected) {
                return Err(Error::Denied("ChatGPT returned a different client".into()));
            }
            client_id = Some(expected.clone());
        }
        let client_id = client_id
            .filter(|s| !s.is_empty() && s.len() <= 512 && s != "dynamic_agent_client")
            .ok_or_else(|| Error::Denied("ChatGPT returned no registered client".into()))?;
        Ok(CodeExchange {
            code,
            client_id,
            nonce: self.nonce,
            verifier: self.verifier,
            redirect: self.redirect,
            expected_subject: self.previous.map(|(_, subject)| subject),
        })
    }
}

impl CodeExchange {
    /// Exchange the one-use code with OpenAI and verify its signed identity.
    pub async fn exchange(self) -> Result<PlanGrant> {
        crate::tls::install_provider();
        let client = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(20))
            .build()
            .map_err(|_| Error::Internal("ChatGPT sign-in client could not start".into()))?;
        let response = client
            .post(TOKEN)
            .form(&[
                ("grant_type", "authorization_code"),
                ("client_id", self.client_id.as_str()),
                ("code", self.code.as_str()),
                ("code_verifier", self.verifier.as_str()),
                ("redirect_uri", self.redirect.as_str()),
                ("resource", RESOURCE),
            ])
            .send()
            .await
            .map_err(|_| Error::Host("ChatGPT code exchange failed".into()))?;
        let token_bytes = bounded(response).await?;
        let response = client
            .get(JWKS)
            .send()
            .await
            .map_err(|_| Error::Host("ChatGPT signing keys unavailable".into()))?;
        let key_bytes = bounded(response).await?;
        let keys: JwkSet = serde_json::from_slice(&key_bytes)
            .map_err(|_| Error::Denied("invalid ChatGPT signing keys".into()))?;
        let body = std::str::from_utf8(&token_bytes)
            .map_err(|_| Error::Denied("invalid ChatGPT token response".into()))?;
        self.verify(body, &keys)
    }

    /// Validate identity, audience, nonce and the granted plan permission.
    fn verify(self, token_reply: &str, keys: &JwkSet) -> Result<PlanGrant> {
        let tokens: TokenReply = serde_json::from_str(token_reply)
            .map_err(|_| Error::Denied("invalid ChatGPT token response".into()))?;
        if !tokens.token_type.eq_ignore_ascii_case("bearer")
            || tokens.expires_in == 0
            || tokens.access_token.is_empty()
            || tokens.refresh_token.is_empty()
            || !tokens
                .scope
                .split_whitespace()
                .any(|s| s == "chatgpt.tokens.use.direct")
        {
            return Err(Error::Denied(
                "ChatGPT plan permission was not granted".into(),
            ));
        }
        let identity = crate::oidc::verify_id_token(
            &tokens.id_token,
            keys,
            ISSUER,
            &self.client_id,
            &self.nonce,
        )?;
        if self
            .expected_subject
            .as_ref()
            .is_some_and(|subject| subject != &identity.subject)
        {
            return Err(Error::Denied("ChatGPT returned a different account".into()));
        }
        Ok(PlanGrant {
            identity,
            client_id: self.client_id,
            access_token: tokens.access_token,
            refresh_token: tokens.refresh_token,
            id_token: tokens.id_token,
            expires_in: tokens.expires_in,
        })
    }
}

pub(crate) async fn bounded(response: reqwest::Response) -> Result<Vec<u8>> {
    if !response.status().is_success() {
        return Err(Error::Denied("ChatGPT sign-in request was refused".into()));
    }
    bounded_body(response).await
}

pub(crate) async fn bounded_body(mut response: reqwest::Response) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| Error::Host("ChatGPT sign-in response failed".into()))?
    {
        if bytes.len().saturating_add(chunk.len()) > 256 * 1024 {
            return Err(Error::Denied(
                "ChatGPT sign-in response is too large".into(),
            ));
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    proptest! {
        #[test]
        fn arbitrary_wrong_states_are_never_accepted(wrong in ".{0,256}") {
            let (pending, authorization) = PendingLogin::new(uuid::Uuid::new_v4(), "http://127.0.0.1:31415/auth/callback").unwrap();
            let actual = authorization.query_pairs().find(|(k,_)| k == "state").unwrap().1;
            prop_assume!(wrong != actual);
            let mut callback = Url::parse("http://127.0.0.1:31415/auth/callback").unwrap();
            callback.query_pairs_mut().append_pair("state", &wrong).append_pair("code", "test").append_pair("client_id", "test-client");
            prop_assert!(pending.accept(callback.as_str()).is_err());
        }
    }

    #[test]
    fn login_uses_pkce_and_rejects_a_different_callback_state() {
        let (pending, url) =
            PendingLogin::new(uuid::Uuid::new_v4(), "http://127.0.0.1:31415/auth/callback")
                .unwrap();
        let pairs: std::collections::HashMap<_, _> = url.query_pairs().into_owned().collect();
        assert_eq!(pairs["code_challenge_method"], "S256");
        assert_eq!(pairs["client_id"], "dynamic_agent_client");
        assert!(
            pairs["scope"]
                .split_whitespace()
                .any(|s| s == "chatgpt.tokens.use.direct")
        );
        assert!(
            pending
                .accept("http://127.0.0.1:31415/auth/callback?state=wrong&code=x&client_id=y")
                .is_err()
        );
    }

    #[test]
    fn login_rejects_remote_callbacks_and_duplicate_parameters() {
        assert!(
            PendingLogin::new(uuid::Uuid::new_v4(), "http://localhost:31415/auth/callback")
                .is_err()
        );
        let (pending, url) =
            PendingLogin::new(uuid::Uuid::new_v4(), "http://127.0.0.1:31415/auth/callback")
                .unwrap();
        let state = url.query_pairs().find(|(k, _)| k == "state").unwrap().1;
        let callback = format!(
            "http://127.0.0.1:31415/auth/callback?state={state}&state={state}&code=x&client_id=y"
        );
        assert!(pending.accept(&callback).is_err());
    }

    #[test]
    fn identity_without_plan_scope_is_not_an_inference_grant() {
        let (pending, url) =
            PendingLogin::new(uuid::Uuid::new_v4(), "http://127.0.0.1:31415/auth/callback")
                .unwrap();
        let state = url.query_pairs().find(|(k, _)| k == "state").unwrap().1;
        let callback = format!(
            "http://127.0.0.1:31415/auth/callback?state={state}&code=test-code&client_id=test-client"
        );
        let code = pending.accept(&callback).unwrap();
        let reply = r#"{"access_token":"a","refresh_token":"r","id_token":"i","token_type":"Bearer","expires_in":100,"scope":"openid profile email"}"#;
        assert!(code.verify(reply, &JwkSet { keys: vec![] }).is_err());
    }

    #[test]
    fn returning_sign_in_keeps_the_registered_client() {
        let (pending, url) = PendingLogin::with_previous(
            uuid::Uuid::new_v4(),
            "http://127.0.0.1:31415/auth/callback",
            Some(("original-client".into(), "subject".into())),
        )
        .unwrap();
        let pairs: std::collections::HashMap<_, _> = url.query_pairs().into_owned().collect();
        assert_eq!(pairs["client_id"], "original-client");
        assert!(!pairs.contains_key("agent_name_hint"));
        assert_eq!(pairs["prompt"], "consent");
        let callback = format!(
            "http://127.0.0.1:31415/auth/callback?state={}&code=test&client_id=different",
            pairs["state"]
        );
        assert!(pending.accept(&callback).is_err());
    }
}

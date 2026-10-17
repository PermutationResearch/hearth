//! A stand-in identity provider that signs real ES256 ID tokens with a test
//! key and checks them with the production `verify_id_token`, so tests
//! exercise the same verification as a real login.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use hearth_control::auth::IdentityProvider;
use hearth_control::oidc::{Identity, verify_id_token};
use hearth_control::secret::pkce_challenge;
use hearth_control::{Error, Result};
use jsonwebtoken::jwk::JwkSet;
use jsonwebtoken::{Algorithm, EncodingKey, Header, encode};
use serde_json::{Value, json};

pub const ISSUER: &str = "https://idp.test";
pub const CLIENT_ID: &str = "hearth";
pub const KID: &str = "test-key-1";

/// Test-only keys, generated for these tests (P-256, PKCS#8).
const IDP_KEY: &str = "-----BEGIN PRIVATE KEY-----
MIGHAgEAMBMGByqGSM49AgEGCCqGSM49AwEHBG0wawIBAQQgATuBixjGi6aYKyoC
xtTAE97OTFfFcNwUJjDk02a9kyKhRANCAASA+I+kNFIsttqAuuo+xoSR6JkQOdMF
PS+TgWcy8TRt2eJnciW9ztYBSj9wd9imke0RTrRu4HTLwHG9NpyqhXbI
-----END PRIVATE KEY-----
";
const ATTACKER_KEY: &str = "-----BEGIN PRIVATE KEY-----
MIGHAgEAMBMGByqGSM49AgEGCCqGSM49AwEHBG0wawIBAQQg05uCYvssw8ntCQdM
+fjmIySt8wbJ8E9su3J4ZbIYOiihRANCAARMTEXnmkxC8nxkdh5pQ4k37gvBCNWT
ZLc1q4vt3eNtArNQQSu0SAEtxAECVxAbuUS8IC14MviMpqU7z0AtQbob
-----END PRIVATE KEY-----
";

/// The provider's published key set: only the real key.
pub fn jwks() -> JwkSet {
    serde_json::from_value(json!({"keys": [{
        "kty": "EC", "crv": "P-256", "kid": KID, "alg": "ES256", "use": "sig",
        "x": "gPiPpDRSLLbagLrqPsaEkeiZEDnTBT0vk4FnMvE0bdk",
        "y": "4mdyJb3O1gFKP3B32KaR7RFOtG7gdMvAcb02nKqFdsg"
    }]}))
    .unwrap()
}

pub fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs()
}

pub fn claims(subject: &str, nonce: &str) -> Value {
    json!({
        "iss": ISSUER,
        "sub": subject,
        "aud": CLIENT_ID,
        "iat": now(),
        "exp": now() + 300,
        "nonce": nonce,
        "email": format!("{subject}@example.test"),
        "email_verified": true,
        "name": subject,
    })
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Signer {
    Provider,
    Attacker,
}

pub fn sign(claims: &Value, signer: Signer) -> String {
    let mut header = Header::new(Algorithm::ES256);
    header.kid = Some(KID.into());
    let pem = match signer {
        Signer::Provider => IDP_KEY,
        Signer::Attacker => ATTACKER_KEY,
    };
    encode(
        &header,
        claims,
        &EncodingKey::from_ec_pem(pem.as_bytes()).unwrap(),
    )
    .unwrap()
}

pub struct FakeIdp {
    /// code -> (token, PKCE challenge the code was issued for)
    codes: Mutex<HashMap<String, (String, String)>>,
    /// (state, nonce, code_challenge) of the latest authorize request.
    last: Mutex<Option<(String, String, String)>>,
}

impl FakeIdp {
    pub fn new() -> FakeIdp {
        FakeIdp {
            codes: Mutex::new(HashMap::new()),
            last: Mutex::new(None),
        }
    }

    pub fn last_authorize(&self) -> (String, String, String) {
        self.last
            .lock()
            .unwrap()
            .clone()
            .expect("no authorize request yet")
    }

    /// Let the user "sign in": the provider will answer `code` with this
    /// signed token, for the PKCE challenge of the latest authorize request.
    pub fn issue(&self, code: &str, token: String) {
        let (_, _, challenge) = self.last_authorize();
        self.codes
            .lock()
            .unwrap()
            .insert(code.into(), (token, challenge));
    }
}

impl IdentityProvider for FakeIdp {
    async fn authorize_url(
        &self,
        state: &str,
        nonce: &str,
        code_challenge: &str,
    ) -> Result<String> {
        *self.last.lock().unwrap() = Some((state.into(), nonce.into(), code_challenge.into()));
        Ok(format!(
            "https://idp.test/authorize?state={state}&nonce={nonce}"
        ))
    }

    async fn complete(&self, code: &str, code_verifier: &str, nonce: &str) -> Result<Identity> {
        let (token, challenge) = self
            .codes
            .lock()
            .unwrap()
            .remove(code)
            .ok_or_else(|| Error::Denied("provider: unknown code".into()))?;
        if pkce_challenge(code_verifier) != challenge {
            return Err(Error::Denied("provider: PKCE verifier mismatch".into()));
        }
        verify_id_token(&token, &jwks(), ISSUER, CLIENT_ID, nonce)
    }
}

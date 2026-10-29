//! PACT (Personal Agent Consent & Trust Protocol) §3 personal-agent identity:
//! the short-lived ES256 `pa-jwt` a personal agent signs, and the JWKS it
//! publishes. Pure: no key loading or network. `hearth-control` owns key
//! files (like its Ed25519 gateway keys) and the HTTP/DB wiring; this crate
//! is the platform-independent, unit-testable core.
//!
//! Wire contract: <https://github.com/openpactprotocol/openpactprotocol/blob/main/docs/spec.md>

mod wire;

pub use wire::{
    AgentCard, AgentInterface, DEVICE_CODE_GRANT_TYPE, DeviceAuthorizationRequest,
    DeviceAuthorizationResponse, DeviceCodeFlow, DeviceTokenRequest, HttpAuthSecurityScheme,
    Message, OAuth2SecurityScheme, OAuthError, OAuthFlows, ScopeList, SecurityRequirement,
    SecurityScheme, SendMessageRequest, TokenResponse,
};

use jsonwebtoken::jwk::JwkSet;
use jsonwebtoken::{
    Algorithm, DecodingKey, EncodingKey, Header, Validation, decode, decode_header, encode,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// PACT §3.2: `exp` is at most 300 s after `iat` (the reference signer uses 120 s).
pub const MAX_TTL_SECS: u64 = 300;
/// PACT §3.2: reject `iat` more than 30 s in the future (clock skew).
pub const MAX_CLOCK_SKEW_SECS: u64 = 30;

/// One signed personal-agent JWT. Field names are the JWT claim names.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PaJwt {
    /// The personal agent's registered issuer (an HTTPS URL).
    pub iss: String,
    /// Stable, opaque, per User. MUST NOT contain personal data.
    pub sub: String,
    /// The Provider-assigned audience, verbatim. One string, never derived
    /// from a card URL.
    pub aud: String,
    /// Issuance time in Unix seconds.
    pub iat: u64,
    /// Expiration time in Unix seconds; must follow `iat` within the TTL limit.
    pub exp: u64,
    /// Optional token identifier supplied by the issuer.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub jti: Option<String>,
}

/// A PACT identity or wire-contract operation failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PactError(String);

impl std::fmt::Display for PactError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for PactError {}

/// Sign `claims` as an ES256 `pa-jwt` with the given key and `kid`.
///
/// Rejects empty identities and a nonpositive lifetime or one exceeding
/// [`MAX_TTL_SECS`]. The receiver checks expiry and future issuance against its clock.
pub fn mint(claims: &PaJwt, key: &EncodingKey, kid: &str) -> Result<String, PactError> {
    if claims.iss.trim().is_empty() || claims.sub.trim().is_empty() || claims.aud.trim().is_empty()
    {
        return Err(PactError("iss, sub and aud are required".into()));
    }
    if claims.exp <= claims.iat {
        return Err(PactError("exp must be after iat".into()));
    }
    if claims.exp - claims.iat > MAX_TTL_SECS {
        return Err(PactError(format!(
            "exp is at most {MAX_TTL_SECS}s after iat"
        )));
    }
    let mut header = Header::new(Algorithm::ES256);
    header.kid = Some(kid.to_owned());
    encode(&header, claims, key).map_err(|e| PactError(e.to_string()))
}

/// Build a JWKS from P-256 public points: `(kid, x, y)` with `x`/`y` base64url.
pub fn jwks(keys: &[(&str, &str, &str)]) -> Result<JwkSet, PactError> {
    let list: Vec<Value> = keys
        .iter()
        .map(|&(kid, x, y)| {
            json!({
                "kty": "EC", "crv": "P-256", "kid": kid, "alg": "ES256", "use": "sig",
                "x": x, "y": y,
            })
        })
        .collect();
    serde_json::from_value(json!({ "keys": list })).map_err(|e| PactError(e.to_string()))
}

/// Verify a `pa-jwt` against a key set, for the given issuer and audience.
///
/// Accepts only ES256/RS256 (never `none` or HMAC), resolves the key by `kid`,
/// enforces `exp`/`iss`/`aud`/`sub` with at most [`MAX_CLOCK_SKEW_SECS`]
/// leeway, and rejects a token whose lifetime exceeds [`MAX_TTL_SECS`].
pub fn verify(
    token: &str,
    keys: &JwkSet,
    issuer: &str,
    audience: &str,
) -> Result<PaJwt, PactError> {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|_| PactError("system clock precedes Unix epoch".into()))?
        .as_secs();
    verify_at(token, keys, issuer, audience, now)
}

/// Verify a personal-agent token using an explicit Unix timestamp.
///
/// This uses the same signature and claims checks as [`verify`], with a caller-owned clock.
pub fn verify_at(
    token: &str,
    keys: &JwkSet,
    issuer: &str,
    audience: &str,
    now: u64,
) -> Result<PaJwt, PactError> {
    let reject = |why: String| PactError(why);
    let header = decode_header(token).map_err(|e| reject(e.to_string()))?;
    if !matches!(header.alg, Algorithm::ES256 | Algorithm::RS256) {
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
    validation.set_audience(&[audience]);
    validation.leeway = MAX_CLOCK_SKEW_SECS;
    // jsonwebtoken validates expiry against the wall clock. This function's
    // explicit clock owns all temporal checks after signature verification.
    validation.validate_exp = false;
    validation.set_required_spec_claims(&["exp", "iss", "aud", "sub"]);
    let claims = decode::<PaJwt>(token, &key, &validation)
        .map_err(|e| reject(e.to_string()))?
        .claims;

    if claims.iss.trim().is_empty() || claims.sub.trim().is_empty() || claims.aud.trim().is_empty()
    {
        return Err(reject("iss, sub and aud are required".into()));
    }
    let lifetime = claims
        .exp
        .checked_sub(claims.iat)
        .filter(|lifetime| *lifetime > 0)
        .ok_or_else(|| reject("exp must be after iat".into()))?;
    if lifetime > MAX_TTL_SECS {
        return Err(reject(format!("exp is at most {MAX_TTL_SECS}s after iat")));
    }
    if claims.iat > now.saturating_add(MAX_CLOCK_SKEW_SECS) {
        return Err(reject("iat is more than 30s in the future".into()));
    }
    if claims.exp < now.saturating_sub(MAX_CLOCK_SKEW_SECS) {
        return Err(reject("token has expired".into()));
    }
    Ok(claims)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    // Reuse the repository's public test fixture; do not duplicate private-key text.
    const PEM: &str = include_str!("../../hearth-control/tests/fixtures/attacker.p8.pem");
    const X: &str = "TExF55pMQvJ8ZHYeaUOJN-4LwQjVk2S3NauL7d3jbQI";
    const Y: &str = "s1BBK7RIAS3EAQJXEBu5RLwgLXgy-IympTvPQC1Buhs";
    const KID: &str = "test-key-1";
    const ISS: &str = "https://hearth.test";
    const AUD: &str = "brand-audience";

    fn key() -> EncodingKey {
        EncodingKey::from_ec_pem(PEM.as_bytes()).unwrap()
    }

    fn now() -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs()
    }

    fn claims() -> PaJwt {
        PaJwt {
            iss: ISS.into(),
            sub: "user-1".into(),
            aud: AUD.into(),
            iat: now(),
            exp: now() + 120,
            jti: None,
        }
    }

    #[test]
    fn mints_and_verifies_round_trip() {
        let token = mint(&claims(), &key(), KID).unwrap();
        let keys = jwks(&[(KID, X, Y)]).unwrap();
        let back = verify(&token, &keys, ISS, AUD).unwrap();
        assert_eq!(back.sub, "user-1");
        assert_eq!(back.aud, AUD);
        assert_eq!(back.iss, ISS);
    }

    #[test]
    fn rejects_ttl_over_300s_at_mint() {
        let mut c = claims();
        c.exp = c.iat + MAX_TTL_SECS + 1;
        assert!(mint(&c, &key(), KID).is_err());
    }

    #[test]
    fn rejects_wrong_audience() {
        let token = mint(&claims(), &key(), KID).unwrap();
        let keys = jwks(&[(KID, X, Y)]).unwrap();
        assert!(verify(&token, &keys, ISS, "other-audience").is_err());
    }

    #[test]
    fn rejects_tampering() {
        let token = mint(&claims(), &key(), KID).unwrap();
        let mut t = token.into_bytes();
        let last = t.len() - 1;
        t[last] ^= 1;
        let keys = jwks(&[(KID, X, Y)]).unwrap();
        assert!(verify(&String::from_utf8(t).unwrap(), &keys, ISS, AUD).is_err());
    }
    fn signed_unchecked(claims: &Value) -> String {
        let mut header = Header::new(Algorithm::ES256);
        header.kid = Some(KID.into());
        encode(&header, claims, &key()).expect("fixture signing key")
    }

    fn fixed_claims() -> Value {
        json!({"iss": ISS, "aud": AUD, "sub": "opaque-user", "iat": 10_000, "exp": 10_120})
    }

    fn check_at(claims: &Value, now: u64) -> Result<PaJwt, PactError> {
        verify_at(
            &signed_unchecked(claims),
            &jwks(&[(KID, X, Y)]).unwrap(),
            ISS,
            AUD,
            now,
        )
    }

    #[test]
    fn rejects_future_issuance_beyond_thirty_seconds() {
        let c = fixed_claims();
        assert!(
            check_at(&c, 9_970).is_ok(),
            "exactly thirty seconds is allowed"
        );
        assert!(
            check_at(&c, 9_969).is_err(),
            "thirty-one seconds must be rejected"
        );
    }

    #[test]
    fn rejects_reversed_or_zero_lifetime_without_panicking() {
        let mut c = fixed_claims();
        c["iat"] = json!(10_121);
        assert!(
            check_at(&c, 10_121).is_err(),
            "exp before iat must return an error"
        );
        c["iat"] = c["exp"].clone();
        assert!(
            check_at(&c, 10_120).is_err(),
            "zero lifetime must be rejected"
        );
    }

    #[test]
    fn rejects_expiry_beyond_thirty_second_skew() {
        let c = fixed_claims();
        assert!(check_at(&c, 10_150).is_ok());
        assert!(check_at(&c, 10_151).is_err());
    }

    #[test]
    fn rejects_oversized_lifetime_at_verification() {
        let mut c = fixed_claims();
        c["exp"] = json!(10_300);
        assert!(check_at(&c, 10_000).is_ok());
        c["exp"] = json!(10_301);
        assert!(check_at(&c, 10_000).is_err());
    }

    #[test]
    fn requires_every_identity_and_time_claim() {
        for field in ["iss", "aud", "sub", "iat", "exp"] {
            let mut c = fixed_claims();
            c.as_object_mut().unwrap().remove(field);
            assert!(
                check_at(&c, 10_000).is_err(),
                "missing {field} must be rejected"
            );
        }
        for field in ["iss", "aud", "sub"] {
            let mut c = fixed_claims();
            c[field] = json!("");
            assert!(
                check_at(&c, 10_000).is_err(),
                "empty {field} must be rejected"
            );
        }
    }

    #[test]
    fn rejects_wrong_issuer_array_audience_and_unknown_key() {
        let keys = jwks(&[(KID, X, Y)]).unwrap();
        let c = fixed_claims();
        assert!(
            verify_at(
                &signed_unchecked(&c),
                &keys,
                "https://other.test",
                AUD,
                10_000
            )
            .is_err()
        );
        let mut c = c;
        c["aud"] = json!([AUD]);
        assert!(
            check_at(&c, 10_000).is_err(),
            "PACT requires one audience string"
        );
        let keys = jwks(&[("rotated-key", X, Y)]).unwrap();
        assert!(verify_at(&signed_unchecked(&fixed_claims()), &keys, ISS, AUD, 10_000).is_err());
    }

    #[test]
    fn rejects_hmac_and_unsigned_tokens() {
        let keys = jwks(&[(KID, X, Y)]).unwrap();
        let token = encode(
            &Header::new(Algorithm::HS256),
            &fixed_claims(),
            &EncodingKey::from_secret(b"fixture-only"),
        )
        .unwrap();
        assert!(verify_at(&token, &keys, ISS, AUD, 10_000).is_err());
        assert!(verify_at("eyJhbGciOiJub25lIn0.e30.", &keys, ISS, AUD, 10_000).is_err());
    }
}

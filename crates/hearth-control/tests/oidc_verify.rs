use crate::common;

use common::idp::{CLIENT_ID, ISSUER, KID, Signer, claims, jwks, now, sign};
use hearth_control::Error;
use hearth_control::config::is_loopback_url;
use hearth_control::oidc::verify_id_token;
use hearth_control::secret::{base64url, constant_time_eq, pkce_challenge};
use jsonwebtoken::{Algorithm, EncodingKey, Header, encode};
use serde_json::json;

fn verify(token: &str, nonce: &str) -> hearth_control::Result<hearth_control::oidc::Identity> {
    verify_id_token(token, &jwks(), ISSUER, CLIENT_ID, nonce)
}

fn rejected(result: hearth_control::Result<hearth_control::oidc::Identity>, why: &str) {
    match result {
        Err(Error::Denied(m)) => assert!(m.contains("ID token rejected"), "{why}: {m}"),
        other => panic!("{why}: expected rejection, got {other:?}"),
    }
}

#[test]
fn a_valid_token_yields_the_identity() {
    let id = verify(&sign(&claims("alice", "n1"), Signer::Provider), "n1").unwrap();
    assert_eq!(id.issuer, ISSUER);
    assert_eq!(id.subject, "alice");
    assert_eq!(id.email.as_deref(), Some("alice@example.test"));
}

#[test]
fn a_token_signed_by_another_key_is_rejected() {
    rejected(
        verify(&sign(&claims("alice", "n1"), Signer::Attacker), "n1"),
        "forged signature",
    );
}

#[test]
fn expiry_allows_60_seconds_of_skew_and_no_more() {
    let mut c = claims("alice", "n1");
    c["exp"] = json!(now() - 30);
    assert!(
        verify(&sign(&c, Signer::Provider), "n1").is_ok(),
        "30 s of skew is tolerated"
    );
    c["exp"] = json!(now() - 120);
    rejected(
        verify(&sign(&c, Signer::Provider), "n1"),
        "expired 2 minutes ago",
    );
}

#[test]
fn issuer_audience_and_authorized_party_must_be_ours() {
    let mut c = claims("alice", "n1");
    c["iss"] = json!("https://evil.test");
    rejected(verify(&sign(&c, Signer::Provider), "n1"), "issuer");

    let mut c = claims("alice", "n1");
    c["aud"] = json!("another-client");
    rejected(verify(&sign(&c, Signer::Provider), "n1"), "audience");

    let mut c = claims("alice", "n1");
    c["aud"] = json!([CLIENT_ID, "another-client"]);
    c["azp"] = json!("another-client");
    rejected(
        verify(&sign(&c, Signer::Provider), "n1"),
        "authorized party",
    );
}

#[test]
fn the_nonce_must_be_this_logins() {
    rejected(
        verify(
            &sign(&claims("alice", "other-login"), Signer::Provider),
            "n1",
        ),
        "nonce mismatch",
    );
    let mut c = claims("alice", "n1");
    c.as_object_mut().unwrap().remove("nonce");
    rejected(verify(&sign(&c, Signer::Provider), "n1"), "nonce missing");
}

#[test]
fn hmac_and_unknown_keys_are_rejected() {
    // Algorithm confusion: HS256 keyed with the provider's public coordinates.
    let mut header = Header::new(Algorithm::HS256);
    header.kid = Some(KID.into());
    let token = encode(
        &header,
        &claims("alice", "n1"),
        &EncodingKey::from_secret(b"gPiPpDRSLLbagLrqPsaEkeiZEDnTBT0vk4FnMvE0bdk"),
    )
    .unwrap();
    rejected(verify(&token, "n1"), "HS256");

    let mut header = Header::new(Algorithm::ES256);
    header.kid = Some("rotated-away".into());
    let token = encode(
        &header,
        &claims("alice", "n1"),
        &EncodingKey::from_ec_pem(include_bytes!("fixtures/attacker.p8.pem")).unwrap(),
    )
    .unwrap();
    rejected(verify(&token, "n1"), "unknown kid");
}

#[test]
fn an_unverified_email_is_not_trusted() {
    let mut c = claims("alice", "n1");
    c["email_verified"] = json!(false);
    let id = verify(&sign(&c, Signer::Provider), "n1").unwrap();
    assert_eq!(id.email, None);
}

#[test]
fn pkce_and_encoding_match_the_rfc_vectors() {
    // RFC 7636 appendix B.
    assert_eq!(
        pkce_challenge("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"),
        "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
    );
    // RFC 4648 section 10, URL-safe alphabet, no padding.
    for (input, out) in [
        ("", ""),
        ("f", "Zg"),
        ("fo", "Zm8"),
        ("foo", "Zm9v"),
        ("foob", "Zm9vYg"),
        ("fooba", "Zm9vYmE"),
        ("foobar", "Zm9vYmFy"),
    ] {
        assert_eq!(base64url(input.as_bytes()), out);
    }
    assert!(
        constant_time_eq("abc", "abc")
            && !constant_time_eq("abc", "abd")
            && !constant_time_eq("abc", "ab")
    );
}

#[test]
fn only_plain_http_loopback_counts_as_loopback() {
    assert!(is_loopback_url("http://127.0.0.1:8080"));
    assert!(is_loopback_url("http://[::1]:8080/"));
    assert!(
        !is_loopback_url("https://[::1]:8080/"),
        "the scheme must be http"
    );
    assert!(!is_loopback_url("http://hearth.example.org"));
    assert!(
        !is_loopback_url("http://localhost:8080"),
        "names can resolve anywhere"
    );
}

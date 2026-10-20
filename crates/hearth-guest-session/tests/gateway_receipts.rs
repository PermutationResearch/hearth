use ed25519_dalek::SigningKey;
use hearth_guest_session::*;
mod receipt_support;
use receipt_support::*;
fn gateway() -> RootReceiptClaims {
    let mut claims = claims(binding());
    claims.challenge.expires_at = 115;
    claims.payload = RootReceiptPayload::GatewayRequest {
        request: RootGatewayRequest {
            method: "POST".into(),
            path: "/v1/messages".into(),
            body_sha256: "12".repeat(32),
            authorization_sha256: "34".repeat(32),
            headers_sha256: "56".repeat(32),
            content_type: Some("application/json".into()),
            content_encoding: None,
        },
    };
    claims
}
#[test]
fn gateway_receipt_signs_bounded_request_metadata_without_secret_header() {
    let key = SigningKey::from_bytes(&[71; 32]);
    let signed =
        SignedRootReceipt::sign(gateway(), &key).expect("root-origin request metadata signs");
    signed
        .verify_signature(&key.verifying_key())
        .expect("strict gateway signature");
    let bytes = serde_json::to_vec(&signed).unwrap();
    assert!(SignedRootReceipt::from_json(&bytes).is_ok());
    let mut changed = serde_json::to_value(&signed).unwrap();
    changed["claims"]["payload"]["request"]["body_sha256"] = serde_json::json!("56".repeat(32));
    let changed: SignedRootReceipt = serde_json::from_value(changed).unwrap();
    assert!(changed.verify_signature(&key.verifying_key()).is_err());
}
#[test]
fn gateway_signer_refuses_long_lived_or_ambiguous_request_evidence() {
    let key = SigningKey::from_bytes(&[71; 32]);
    SignedRootReceipt::sign(gateway(), &key).expect("valid baseline");
    let mut claims = gateway();
    claims.challenge.expires_at = 116;
    assert!(SignedRootReceipt::sign(claims, &key).is_err());
    for (pointer, value) in [
        (
            "/payload/request/method",
            serde_json::json!("POST\r\nInjected:yes"),
        ),
        (
            "/payload/request/path",
            serde_json::json!("https://untrusted/"),
        ),
        ("/payload/request/body_sha256", serde_json::json!("")),
        (
            "/payload/request/content_type",
            serde_json::json!("application/json\r\nInjected:yes"),
        ),
    ] {
        let mut claims = serde_json::to_value(gateway()).unwrap();
        *claims.pointer_mut(pointer).unwrap() = value;
        assert!(
            SignedRootReceipt::sign(serde_json::from_value(claims).unwrap(), &key).is_err(),
            "reject {pointer}"
        );
    }
}

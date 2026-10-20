use ed25519_dalek::{Signer, SigningKey};
use hearth_control::native_transport::*;
use hearth_guest_session::*;
use serde_json::{Value, json};
use uuid::Uuid;
#[path = "../../hearth-guest-session/tests/receipt_support/mod.rs"]
mod receipt_support;
fn request() -> RootGatewayRequest {
    RootGatewayRequest {
        method: "POST".into(),
        path: "/v1/messages".into(),
        body_sha256: "12".repeat(32),
        authorization_sha256: "34".repeat(32),
        headers_sha256: "56".repeat(32),
        content_type: Some("application/json".into()),
        content_encoding: None,
    }
}
fn fixture() -> (NativeTransportVerifier, RootReceiptClaims) {
    let mut claims = receipt_support::claims(receipt_support::binding());
    claims.challenge.expires_at = 115;
    claims.payload = RootReceiptPayload::GatewayRequest { request: request() };
    let verifier = NativeTransportVerifier::new(
        claims.machine,
        claims.boot_id,
        SigningKey::from_bytes(&[71; 32]).verifying_key().to_bytes(),
    )
    .unwrap();
    (verifier, claims)
}
fn sign(claims: &RootReceiptClaims, key: &SigningKey) -> Vec<u8> {
    fn append(value: &Value, out: &mut Vec<u8>) {
        match value {
            Value::Object(map) => {
                out.push(b'{');
                let mut keys: Vec<_> = map.keys().collect();
                keys.sort();
                for (i, key) in keys.iter().enumerate() {
                    if i > 0 {
                        out.push(b',');
                    }
                    out.extend(serde_json::to_vec(key).unwrap());
                    out.push(b':');
                    append(&map[*key], out);
                }
                out.push(b'}');
            }
            Value::Array(items) => {
                out.push(b'[');
                for (i, item) in items.iter().enumerate() {
                    if i > 0 {
                        out.push(b',');
                    }
                    append(item, out);
                }
                out.push(b']');
            }
            other => out.extend(serde_json::to_vec(other).unwrap()),
        }
    }
    let mut bytes = b"hearth.guest-session.root-receipt.v1\0".to_vec();
    append(&serde_json::to_value(claims).unwrap(), &mut bytes);
    let signature: String = key
        .sign(&bytes)
        .to_bytes()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    serde_json::to_vec(&json!({"claims":claims,"signature":signature})).unwrap()
}
fn positive() {
    let (verifier, claims) = fixture();
    let bytes = sign(&claims, &SigningKey::from_bytes(&[71; 32]));
    let verified = verifier
        .verify_gateway_request(&bytes, &claims.binding, &request(), 102)
        .expect("enrolled root request signature and exact observed metadata");
    assert_eq!(verified.binding(), &claims.binding);
    assert_eq!(verified.machine_boot_id(), claims.boot_id);
    assert_eq!(verified.request(), &request());
    assert_eq!(verified.challenge(), &claims.challenge);
    assert_eq!(verified.receipt_bytes(), bytes);
    assert_eq!(verified.signing_key_sha256().len(), 64);
}
#[test]
fn root_gateway_request_verifies_exact_bytes_metadata_and_replay_nonce() {
    positive();
}
#[test]
fn gateway_request_rejects_wrong_root_boot_scope_and_observed_http_metadata() {
    positive();
    let (verifier, claims) = fixture();
    let bytes = sign(&claims, &SigningKey::from_bytes(&[72; 32]));
    assert!(
        verifier
            .verify_gateway_request(&bytes, &claims.binding, &request(), 102)
            .is_err()
    );
    for pointer in ["/boot_id", "/binding/person", "/binding/run"] {
        let (verifier, claims) = fixture();
        let mut changed = serde_json::to_value(&claims).unwrap();
        *changed.pointer_mut(pointer).unwrap() = json!(Uuid::new_v4());
        let changed: RootReceiptClaims = serde_json::from_value(changed).unwrap();
        assert!(
            verifier
                .verify_gateway_request(
                    &sign(&changed, &SigningKey::from_bytes(&[71; 32])),
                    &claims.binding,
                    &request(),
                    102
                )
                .is_err(),
            "reject {pointer}"
        );
    }
    for (pointer, value) in [
        ("/method", json!("GET")),
        ("/path", json!("/v1/responses")),
        ("/body_sha256", json!("56".repeat(32))),
        ("/authorization_sha256", json!("78".repeat(32))),
        ("/content_type", json!("text/plain")),
        ("/content_encoding", json!("gzip")),
    ] {
        let (verifier, claims) = fixture();
        let mut observed = serde_json::to_value(request()).unwrap();
        *observed.pointer_mut(pointer).unwrap() = value;
        let observed: RootGatewayRequest = serde_json::from_value(observed).unwrap();
        assert!(
            verifier
                .verify_gateway_request(
                    &sign(&claims, &SigningKey::from_bytes(&[71; 32])),
                    &claims.binding,
                    &observed,
                    102
                )
                .is_err(),
            "reject mismatched {pointer}"
        );
    }
}
#[test]
fn root_gateway_freshness_is_short_bounded_and_not_controller_cleanup_evidence() {
    positive();
    let (verifier, claims) = fixture();
    let bytes = sign(&claims, &SigningKey::from_bytes(&[71; 32]));
    assert!(
        verifier
            .verify_gateway_request(&bytes, &claims.binding, &request(), 115)
            .is_err()
    );
    let (verifier, mut claims) = fixture();
    claims.challenge.expires_at = 116;
    assert!(
        verifier
            .verify_gateway_request(
                &sign(&claims, &SigningKey::from_bytes(&[71; 32])),
                &claims.binding,
                &request(),
                102
            )
            .is_err()
    );
    let (verifier, mut claims) = fixture();
    claims.issued_at = 103;
    assert!(
        verifier
            .verify_gateway_request(
                &sign(&claims, &SigningKey::from_bytes(&[71; 32])),
                &claims.binding,
                &request(),
                102
            )
            .is_err()
    );
    let (verifier, claims) = fixture();
    let pending = verifier.challenge(claims.binding.clone(), 100).unwrap();
    let mut claims = claims;
    claims.challenge = pending.challenge().clone();
    claims.challenge.expires_at = 115;
    assert!(
        pending
            .verify_cleanup(&sign(&claims, &SigningKey::from_bytes(&[71; 32])), 102)
            .is_err()
    );
}

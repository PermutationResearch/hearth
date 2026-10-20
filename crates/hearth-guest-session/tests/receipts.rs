use ed25519_dalek::SigningKey;
use hearth_guest_session::*;
mod receipt_support;
use receipt_support::*;

#[test]
fn stopped_receipt_signs_complete_binding_and_survives_strict_wire_roundtrip() {
    let key = SigningKey::from_bytes(&[71; 32]);
    let claims = claims(binding());
    let expected = claims.binding.clone();
    let signed = SignedRootReceipt::sign(claims, &key)
        .expect("root signer must produce bounded typed evidence");
    let wire = serde_json::to_vec(&signed).unwrap();
    let decoded = SignedRootReceipt::from_json(&wire).expect("own signed receipt decodes");
    decoded
        .verify_signature(&key.verifying_key())
        .expect("root signature verifies");
    assert_eq!(decoded.claims.binding, expected);
    assert_eq!(decoded.claims.version, 1);
}
#[test]
fn root_signature_rejects_changed_scope_boot_challenge_artifact_and_report() {
    let key = SigningKey::from_bytes(&[71; 32]);
    let signed = SignedRootReceipt::sign(claims(binding()), &key).expect("valid baseline");
    signed
        .verify_signature(&key.verifying_key())
        .expect("baseline verifies");
    let baseline = serde_json::to_value(&signed).unwrap();
    let changes = [
        ("machine", serde_json::json!(uuid::Uuid::new_v4())),
        ("boot_id", serde_json::json!(uuid::Uuid::new_v4())),
        ("issued_at", serde_json::json!(102)),
    ];
    for (field, value) in changes {
        let mut changed = baseline.clone();
        changed["claims"][field] = value;
        let receipt: SignedRootReceipt = serde_json::from_value(changed).unwrap();
        assert!(
            receipt.verify_signature(&key.verifying_key()).is_err(),
            "unsigned {field} replacement"
        );
    }
    for pointer in [
        "/claims/binding/artifact/sha256",
        "/claims/binding/policy_sha256",
        "/claims/challenge/nonce",
    ] {
        let mut changed = baseline.clone();
        *changed.pointer_mut(pointer).unwrap() = serde_json::json!("12".repeat(32));
        let receipt: SignedRootReceipt = serde_json::from_value(changed).unwrap();
        assert!(
            receipt.verify_signature(&key.verifying_key()).is_err(),
            "unsigned {pointer} replacement"
        );
    }
    let mut changed = baseline;
    changed["claims"]["payload"]["report"]["cleanup"]["ipc_closed"] = serde_json::json!(false);
    let receipt: SignedRootReceipt = serde_json::from_value(changed).unwrap();
    assert!(receipt.verify_signature(&key.verifying_key()).is_err());
    assert!(
        signed
            .verify_signature(&SigningKey::from_bytes(&[72; 32]).verifying_key())
            .is_err()
    );
}
#[test]
fn root_signer_refuses_incomplete_cleanup_and_mismatched_handle() {
    let key = SigningKey::from_bytes(&[71; 32]);
    let good = claims(binding());
    SignedRootReceipt::sign(good.clone(), &key).expect("valid baseline");
    for field in ["cgroup_empty", "leader_reaped", "ipc_closed"] {
        let mut bad = serde_json::to_value(&good).unwrap();
        bad["payload"]["report"]["cleanup"][field] = serde_json::json!(false);
        assert!(
            SignedRootReceipt::sign(serde_json::from_value(bad).unwrap(), &key).is_err(),
            "cannot attest unfinished {field}"
        );
    }
    let mut bad = good;
    bad.binding.run = uuid::Uuid::new_v4();
    assert!(SignedRootReceipt::sign(bad, &key).is_err());
}
#[test]
fn signed_root_wire_is_bounded_and_rejects_unknown_duplicate_fields() {
    let key = SigningKey::from_bytes(&[71; 32]);
    let signed = SignedRootReceipt::sign(claims(binding()), &key).expect("valid baseline");
    let wire = serde_json::to_vec(&signed).unwrap();
    assert!(SignedRootReceipt::from_json(&wire).is_ok());
    assert!(SignedRootReceipt::from_json(&vec![b' '; ROOT_RECEIPT_MAX_BYTES + 1]).is_err());
    let mut value = serde_json::to_value(&signed).unwrap();
    value["untrusted_extra"] = serde_json::json!(true);
    assert!(SignedRootReceipt::from_json(&serde_json::to_vec(&value).unwrap()).is_err());
    let duplicate = String::from_utf8(wire)
        .unwrap()
        .replacen("{", "{\"signature\":\"00\",", 1);
    assert!(SignedRootReceipt::from_json(duplicate.as_bytes()).is_err());
}

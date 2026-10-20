use ed25519_dalek::{Signer, SigningKey};
use hearth_control::native_transport::*;
use hearth_guest_session::*;
use serde_json::{Value, json};
use uuid::Uuid;

fn binding() -> LaunchBinding {
    let run = Uuid::new_v4();
    LaunchBinding {
        team: Uuid::new_v4(),
        person: Uuid::new_v4(),
        machine: Uuid::new_v4(),
        thread: Uuid::new_v4(),
        run,
        epoch: 1,
        uid: GuestUid::new(25000).unwrap(),
        login: "receiptfixture".into(),
        workspace: "/home/receiptfixture/project".into(),
        state_directory: format!("/home/receiptfixture/.local/state/hearth/{run}"),
        artifact: Artifact {
            name: "native-fixture".into(),
            sha256: "ab".repeat(32),
        },
        policy_sha256: "cd".repeat(32),
        model_route: "fixture-route".into(),
    }
}
struct Fixture {
    binding: LaunchBinding,
    boot: Uuid,
    key: SigningKey,
}
impl Fixture {
    fn new() -> Self {
        Self {
            binding: binding(),
            boot: Uuid::new_v4(),
            key: SigningKey::from_bytes(&[71; 32]),
        }
    }
    fn pending(&self) -> PendingRootReceipt {
        NativeTransportVerifier::new(
            self.binding.machine,
            self.boot,
            self.key.verifying_key().to_bytes(),
        )
        .unwrap()
        .challenge(self.binding.clone(), 100)
        .unwrap()
    }
    fn claims(&self, pending: &PendingRootReceipt) -> Value {
        let b = &self.binding;
        let handle = json!({"thread":b.thread,"run":b.run,"epoch":b.epoch});
        json!({"version":1,"machine":b.machine,"boot_id":self.boot,"binding":b,"handle":handle,"challenge":pending.challenge(),"issued_at":101,"payload":{"kind":"stopped","report":{"handle":handle,"unit":format!("hearth-provider-test-{}-e1.service",b.run.simple()),"status":"Stopped","local_exit":0,"stderr_bytes":0,"cleanup":{"cgroup_empty":true,"leader_reaped":true,"ipc_closed":true}}}})
    }
    fn sign(&self, claims: &Value) -> Vec<u8> {
        sign(claims, &self.key)
    }
}
// Independent test issuer: do not rely on the production signer when testing verification.
fn sign(claims: &Value, key: &SigningKey) -> Vec<u8> {
    fn canonical(value: &Value, out: &mut Vec<u8>) {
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
                    canonical(&map[*key], out);
                }
                out.push(b'}');
            }
            Value::Array(items) => {
                out.push(b'[');
                for (i, item) in items.iter().enumerate() {
                    if i > 0 {
                        out.push(b',');
                    }
                    canonical(item, out);
                }
                out.push(b']');
            }
            other => out.extend(serde_json::to_vec(other).unwrap()),
        }
    }
    let mut bytes = b"hearth.guest-session.root-receipt.v1\0".to_vec();
    canonical(claims, &mut bytes);
    let signature: String = key
        .sign(&bytes)
        .to_bytes()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    serde_json::to_vec(&json!({"claims":claims,"signature":signature})).unwrap()
}
fn positive(f: &Fixture) {
    let pending = f.pending();
    let wire = f.sign(&f.claims(&pending));
    let verified = pending.verify_cleanup(&wire, 102).expect(
        "root signature, exact binding and fresh challenge must yield private verified cleanup",
    );
    assert_eq!(verified.binding(), &f.binding);
    assert_eq!(verified.machine_boot_id(), f.boot);
    assert_eq!(verified.report().status, Status::Stopped);
    assert_eq!(verified.receipt_bytes(), wire);
    assert_eq!(verified.receipt_digest().len(), 64);
}
#[test]
fn valid_cleanup_requires_enrolled_key_and_preserves_evidence() {
    positive(&Fixture::new());
}
#[test]
fn forged_signature_or_person_json_cannot_construct_cleanup() {
    let f = Fixture::new();
    positive(&f);
    let pending = f.pending();
    let wire = sign(&f.claims(&pending), &SigningKey::from_bytes(&[72; 32]));
    assert!(pending.verify_cleanup(&wire, 102).is_err());
    let pending = f.pending();
    assert!(pending.verify_cleanup(br#"{"stopped":true,"cleanup":{"cgroup_empty":true,"leader_reaped":true,"ipc_closed":true}}"#,102).is_err());
}
#[test]
fn signed_receipt_requires_exact_binding_boot_and_handle() {
    let f = Fixture::new();
    positive(&f);
    for pointer in [
        "/binding/team",
        "/binding/person",
        "/binding/thread",
        "/binding/run",
        "/machine",
        "/boot_id",
        "/handle/run",
    ] {
        let pending = f.pending();
        let mut claims = f.claims(&pending);
        *claims.pointer_mut(pointer).unwrap() = json!(Uuid::new_v4());
        assert!(
            pending.verify_cleanup(&f.sign(&claims), 102).is_err(),
            "must reject {pointer}"
        );
    }
    for pointer in ["/binding/artifact/sha256", "/binding/policy_sha256"] {
        let pending = f.pending();
        let mut claims = f.claims(&pending);
        *claims.pointer_mut(pointer).unwrap() = json!("12".repeat(32));
        assert!(
            pending.verify_cleanup(&f.sign(&claims), 102).is_err(),
            "must reject {pointer}"
        );
    }
    for (pointer, value) in [
        ("/binding/uid", json!(25001)),
        ("/binding/login", json!("otherperson")),
        (
            "/binding/workspace",
            json!("/home/receiptfixture/elsewhere"),
        ),
        (
            "/binding/state_directory",
            json!("/home/receiptfixture/.local/state/hearth/other"),
        ),
        ("/binding/model_route", json!("other-model")),
        ("/binding/epoch", json!(2)),
    ] {
        let pending = f.pending();
        let mut claims = f.claims(&pending);
        *claims.pointer_mut(pointer).unwrap() = value;
        assert!(
            pending.verify_cleanup(&f.sign(&claims), 102).is_err(),
            "must reject {pointer}"
        );
    }
}
#[test]
fn prior_challenge_expiry_and_untrusted_issue_time_are_rejected() {
    let f = Fixture::new();
    positive(&f);
    let old = f.pending();
    let wire = f.sign(&f.claims(&old));
    let fresh = f.pending();
    assert_ne!(old.challenge().nonce, fresh.challenge().nonce);
    assert!(fresh.verify_cleanup(&wire, 102).is_err());
    let pending = f.pending();
    let wire = f.sign(&f.claims(&pending));
    assert!(pending.verify_cleanup(&wire, 130).is_err());
    for issued in [99, 103] {
        let pending = f.pending();
        let mut claims = f.claims(&pending);
        claims["issued_at"] = json!(issued);
        assert!(pending.verify_cleanup(&f.sign(&claims), 102).is_err());
    }
}
#[test]
fn incomplete_cleanup_or_admission_cannot_be_treated_as_stopped() {
    let f = Fixture::new();
    positive(&f);
    for field in ["cgroup_empty", "leader_reaped", "ipc_closed"] {
        let pending = f.pending();
        let mut claims = f.claims(&pending);
        claims["payload"]["report"]["cleanup"][field] = json!(false);
        assert!(pending.verify_cleanup(&f.sign(&claims), 102).is_err());
    }
    let pending = f.pending();
    let mut claims = f.claims(&pending);
    claims["payload"]["report"]["status"] = json!("CleanupUncertain");
    assert!(pending.verify_cleanup(&f.sign(&claims), 102).is_err());
    let pending = f.pending();
    let mut claims = f.claims(&pending);
    claims["payload"]["report"]["handle"]["epoch"] = json!(2);
    assert!(pending.verify_cleanup(&f.sign(&claims), 102).is_err());
}
#[test]
fn admission_proves_actual_actor_and_is_not_a_cleanup_receipt() {
    let f = Fixture::new();
    let pending = f.pending();
    let mut claims = f.claims(&pending);
    let handle = claims["handle"].clone();
    claims["payload"] = json!({"kind":"admission","ready":{"handle":handle,"workspace_device":1,"workspace_inode":2,"payload_pid":123,"payload_start_time":"789","gateway_url":"http://127.0.0.1:3421"}});
    let verified = pending
        .verify_admission(&f.sign(&claims), 102)
        .expect("valid admission");
    assert_eq!(verified.ready().payload_pid, 123);
    assert_eq!(verified.ready().payload_start_time, "789");
    let pending = f.pending();
    claims["challenge"] = json!(pending.challenge());
    assert!(pending.verify_cleanup(&f.sign(&claims), 102).is_err());
    for (field, value) in [("payload_pid", json!(0)), ("payload_start_time", json!(""))] {
        let pending = f.pending();
        claims["challenge"] = json!(pending.challenge());
        claims["payload"]["ready"][field] = value;
        assert!(pending.verify_admission(&f.sign(&claims), 102).is_err());
    }
}
#[test]
fn verifier_rejects_truncated_oversized_duplicate_and_unknown_wire() {
    let f = Fixture::new();
    positive(&f);
    let pending = f.pending();
    let wire = f.sign(&f.claims(&pending));
    assert!(
        pending
            .verify_cleanup(&wire[..wire.len() - 1], 102)
            .is_err()
    );
    let pending = f.pending();
    assert!(
        pending
            .verify_cleanup(&vec![b' '; ROOT_RECEIPT_MAX_BYTES + 1], 102)
            .is_err()
    );
    let pending = f.pending();
    let wire = f.sign(&f.claims(&pending));
    let duplicate = String::from_utf8(wire)
        .unwrap()
        .replacen("{", "{\"signature\":\"00\",", 1);
    assert!(pending.verify_cleanup(duplicate.as_bytes(), 102).is_err());
    let pending = f.pending();
    let mut wire: Value = serde_json::from_slice(&f.sign(&f.claims(&pending))).unwrap();
    wire["stopped"] = json!(true);
    assert!(
        pending
            .verify_cleanup(&serde_json::to_vec(&wire).unwrap(), 102)
            .is_err()
    );
}

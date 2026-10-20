#![cfg(target_os = "linux")]
use hearth_guest_session::*;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::path::PathBuf;

fn digest(bytes: impl AsRef<[u8]>) -> String {
    format!("{:x}", Sha256::digest(bytes.as_ref()))
}
fn document() -> Value {
    json!({
        "version":2,"platform":"linux","architecture":"arm64",
        "versions":{"node":"24.21.0","acp":"1.9.0","codex":"0.163.0","claudeAgentSdk":"0.3.302"},
        "productionAvailable":false,"requirements":["Native admission requires qualification"],
        "files":[
            {"path":"hearth-acp","kind":"file","sha256":"ab".repeat(32)},
            {"path":"node","kind":"file","sha256":"cd".repeat(32)},
            {"path":"node_modules/.bin/tool","kind":"symlink","target":"../tool/bin.js","sha256":digest(b"symlink:../tool/bin.js")},
            {"path":"node_modules/tool/bin.js","kind":"file","sha256":"ef".repeat(32)}
        ]
    })
}
fn bytes(value: &Value) -> Vec<u8> {
    serde_json::to_vec(value).unwrap()
}
fn manifest(value: &Value) -> BundleManifest {
    let bytes = bytes(value);
    BundleManifest::decode(&bytes, &digest(&bytes)).expect("valid pinned v2 metadata")
}
fn installed(value: &Value) -> InstalledArtifact {
    InstalledArtifact {
        artifact: Artifact {
            name: "hearth-acp-bundle".into(),
            sha256: digest(bytes(value)),
        },
        executable: PathBuf::from("/opt/hearth/runtime/hearth-acp"),
        arguments: vec![],
        provider: "claude_agent".into(),
        immutable_files: vec![],
        bundle: Some(BundleInstall {
            root: PathBuf::from("/opt/hearth/runtime"),
            entrypoint_sha256: "ab".repeat(32),
        }),
    }
}
#[test]
fn v2_exact_manifest_digest_preserves_explicit_file_and_symlink_identity() {
    let value = document();
    let parsed = manifest(&value);
    assert_eq!(parsed.digest(), digest(bytes(&value)));
    assert_eq!(parsed.architecture(), "arm64");
    assert_eq!(parsed.entries().len(), 4);
    assert!(matches!(&parsed.entries()[0], BundleEntry::File{path,..} if path == "hearth-acp"));
    assert!(
        matches!(&parsed.entries()[2], BundleEntry::Symlink{target,..} if target == "../tool/bin.js")
    );
    let mut changed_bytes = bytes(&value);
    changed_bytes.push(b' ');
    assert!(
        BundleManifest::decode(&changed_bytes, parsed.digest()).is_err(),
        "exact manifest bytes are independently pinned"
    );
}
#[test]
fn legacy_synthetic_config_keeps_executable_digest_without_bundle_metadata() {
    let value = json!({"artifact":{"name":"synthetic","sha256":"ab".repeat(32)},"executable":"/opt/hearth/fixture","arguments":[],"provider":"synthetic","immutable_files":[]});
    let installed: InstalledArtifact = serde_json::from_value(value).unwrap();
    assert!(installed.bundle.is_none());
    let identity = installed
        .identity()
        .expect("legacy synthetic identity remains supported");
    assert_eq!(identity.entrypoint.path, installed.executable);
    assert_eq!(identity.entrypoint.sha256, installed.artifact.sha256);
    assert!(identity.manifest.is_none());
}
#[test]
fn native_identity_separates_whole_bundle_and_entrypoint_pins() {
    let value = document();
    let installed = installed(&value);
    let identity = installed
        .identity()
        .expect("native identity metadata accepted");
    assert_eq!(identity.signed_artifact, installed.artifact);
    assert_eq!(identity.entrypoint.sha256, "ab".repeat(32));
    assert_ne!(identity.entrypoint.sha256, installed.artifact.sha256);
    let manifest_pin = identity.manifest.expect("native manifest pin");
    assert_eq!(
        manifest_pin.path,
        PathBuf::from("/opt/hearth/runtime/manifest.json")
    );
    assert_eq!(manifest_pin.sha256, installed.artifact.sha256);
}
#[test]
fn unchanged_wrapper_cannot_reuse_signed_identity_after_vendor_manifest_changes() {
    let first = document();
    let mut second = first.clone();
    second["files"][3]["sha256"] = json!("12".repeat(32));
    let installed = installed(&second);
    let parsed = manifest(&second);
    let old_artifact = self::installed(&first).artifact;
    assert_eq!(
        installed.bundle.as_ref().unwrap().entrypoint_sha256,
        "ab".repeat(32)
    );
    assert!(
        parsed
            .bind_launch_document(
                &installed,
                &old_artifact,
                json!({"provider":"claude_agent"})
            )
            .is_err()
    );
    assert!(
        parsed
            .bind_launch_document(
                &installed,
                &installed.artifact,
                json!({"provider":"claude_agent"})
            )
            .is_ok()
    );
}
#[test]
fn root_injects_only_exact_signed_manifest_admission_and_rejects_substitution() {
    let value = document();
    let parsed = manifest(&value);
    let installed = installed(&value);
    let original = json!({"provider":"claude_agent","binding":{"modelRoute":"native-route"}});
    let bound = parsed
        .bind_launch_document(&installed, &installed.artifact, original.clone())
        .expect("root injects bundle admission");
    assert_eq!(
        bound["runtimeAdmission"],
        json!({"manifestSha256":installed.artifact.sha256})
    );
    assert_eq!(bound["binding"], original["binding"]);
    assert_eq!(
        parsed
            .bind_launch_document(&installed, &installed.artifact, bound.clone())
            .unwrap(),
        bound
    );
    for admission in [
        json!({"manifestSha256":"00".repeat(32)}),
        json!({"manifestSha256":installed.artifact.sha256,"qualified":true}),
        Value::Null,
    ] {
        let mut bad = original.clone();
        bad["runtimeAdmission"] = admission;
        assert!(
            parsed
                .bind_launch_document(&installed, &installed.artifact, bad)
                .is_err()
        );
    }
}
#[test]
fn malformed_manifest_kind_target_paths_duplicates_and_bounds_are_refused() {
    let mut variants = Vec::new();
    let mut value = document();
    value["version"] = json!(1);
    variants.push(value);
    let mut value = document();
    value["productionAvailable"] = json!(true);
    variants.push(value);
    let mut value = document();
    value["versions"]["node"] = json!("24.20.0");
    variants.push(value);
    let mut value = document();
    value["files"][0]["target"] = json!("node");
    variants.push(value);
    let mut value = document();
    value["files"][2].as_object_mut().unwrap().remove("target");
    variants.push(value);
    let mut value = document();
    value["files"][2]["sha256"] = json!("00".repeat(32));
    variants.push(value);
    for path in [
        "/node",
        "../node",
        "a/../node",
        "a//node",
        "a/./node",
        "manifest.json",
        "",
    ] {
        let mut value = document();
        value["files"][0]["path"] = json!(path);
        variants.push(value);
    }
    for target in ["/etc/passwd", "../../../escape", "", "a\u{0000}b"] {
        let mut value = document();
        value["files"][2]["target"] = json!(target);
        variants.push(value);
    }
    let mut value = document();
    value["files"][1] = value["files"][0].clone();
    variants.push(value);
    let mut value = document();
    value["untrustedPolicyOverride"] = json!(true);
    variants.push(value);
    let mut value = document();
    value["files"] = json!(vec![
        json!({"path":"node","kind":"file","sha256":"00".repeat(32)});
        30001
    ]);
    variants.push(value);
    for bad in variants {
        let encoded = bytes(&bad);
        assert!(
            BundleManifest::decode(&encoded, &digest(&encoded)).is_err(),
            "malformed v2 metadata must fail closed"
        );
    }
    let oversized = vec![b' '; 8 * 1024 * 1024 + 1];
    assert!(BundleManifest::decode(&oversized, &digest(&oversized)).is_err());
}
#[test]
fn profiles_are_fixed_and_manifest_verification_never_enables_native_runtime() {
    let value = document();
    let mut native = installed(&value);
    let native_profile = ResourceProfile::for_installed(&native).unwrap();
    assert_eq!(
        native_profile,
        ResourceProfile {
            memory_mib: 1200,
            cpu_percent: 150,
            tasks_max: 128,
            startup_seconds: 30,
            stop_seconds: 3
        }
    );
    assert!(matches!(
        native.native_execution_admission(),
        Err(LaunchError::Unqualified(_))
    ));
    native.provider = "synthetic".into();
    native.bundle = None;
    assert_eq!(
        ResourceProfile::for_installed(&native).unwrap(),
        ResourceProfile {
            memory_mib: 256,
            cpu_percent: 50,
            tasks_max: 64,
            startup_seconds: 7,
            stop_seconds: 3
        }
    );
}
#[test]
fn native_install_requires_bundle_and_fixed_entrypoint_while_synthetic_rejects_bundle() {
    let value = document();
    let native = installed(&value);
    let mut bad = native.clone();
    bad.bundle = None;
    assert!(bad.identity().is_err());
    let mut bad = native.clone();
    bad.executable = PathBuf::from("/tmp/entrypoint");
    assert!(bad.identity().is_err());
    let mut bad = native.clone();
    bad.bundle.as_mut().unwrap().entrypoint_sha256 = "INVALID".into();
    assert!(bad.identity().is_err());
    let mut bad = native.clone();
    bad.bundle.as_mut().unwrap().root = PathBuf::from("/opt/../runtime");
    assert!(bad.identity().is_err());
    let mut bad = native.clone();
    bad.provider = "synthetic".into();
    assert!(bad.identity().is_err());
    let mut bad = native;
    bad.provider = "unknown".into();
    assert!(bad.identity().is_err());
}
#[test]
fn native_document_binding_checks_entrypoint_inventory_provider_and_wire_bound() {
    let value = document();
    let parsed = manifest(&value);
    let native = installed(&value);
    for bad in [
        json!({"provider":"codex"}),
        json!({"provider":"claude_agent","padding":"x".repeat(16384)}),
        json!([]),
    ] {
        assert!(
            parsed
                .bind_launch_document(&native, &native.artifact, bad)
                .is_err()
        );
    }
    let mut bad = native.clone();
    bad.bundle.as_mut().unwrap().entrypoint_sha256 = "12".repeat(32);
    assert!(
        parsed
            .bind_launch_document(&bad, &bad.artifact, json!({"provider":"claude_agent"}))
            .is_err()
    );
    assert!(
        parsed
            .bind_launch_document(
                &native,
                &native.artifact,
                json!({"provider":"claude_agent"})
            )
            .is_ok()
    );
}

#[test]
fn native_identity_rejects_unsigned_arguments_and_external_pins_but_legacy_synthetic_keeps_them() {
    let native = installed(&document());
    native
        .identity()
        .expect("valid fixed native entrypoint metadata");
    let mut arguments = native.clone();
    arguments.arguments = vec!["--arbitrary-native-option".into()];
    assert!(
        arguments.identity().is_err(),
        "native argv is exclusively the root credential handoff"
    );
    let mut external = native.clone();
    external.immutable_files = vec![FilePin {
        path: PathBuf::from("/opt/other/vendor.js"),
        sha256: "12".repeat(32),
    }];
    assert!(
        external.identity().is_err(),
        "native executable inputs must belong to the signed whole bundle"
    );
    let mut synthetic = native;
    synthetic.provider = "synthetic".into();
    synthetic.bundle = None;
    synthetic.arguments = arguments.arguments;
    synthetic.immutable_files = external.immutable_files;
    synthetic
        .identity()
        .expect("operator-fixed legacy synthetic pins and argv stay compatible");
}

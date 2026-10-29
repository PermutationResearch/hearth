//! Only the external machine executor is replaced; durable file behavior is real.
use hearth_control::fleet::diagnostics::persist_diagnostics;
use hearth_control::fleet::integration::{CommandResult, IntegrationExecutor};
use hearth_control::fleet::retention::RetainedDiagnostic;
use hearth_control::{Error, Result};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::time::Duration;
use uuid::Uuid;
struct Local;
#[async_trait::async_trait]
impl IntegrationExecutor for Local {
    async fn execute(&self, script: &str, timeout: Duration) -> Result<CommandResult> {
        if script.len() > 65_536 {
            return Err(Error::Host(
                "fixture machine command exceeded 64 KiB".into(),
            ));
        }
        let mut command = tokio::process::Command::new("bash");
        command.arg("-c").arg(script).kill_on_drop(true);
        let output = tokio::time::timeout(timeout, command.output())
            .await
            .map_err(|_| Error::Host("fixture executor timed out".into()))??;
        if !output.status.success() {
            eprintln!(
                "fixture diagnostics status={:?} stderr={}",
                output.status.code(),
                String::from_utf8_lossy(&output.stderr)
            );
        }
        Ok(CommandResult {
            status: output.status.code(),
            stdout: output.stdout,
            stderr: output.stderr,
        })
    }
}
struct Scratch(PathBuf);
impl Scratch {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!("hearth-diagnostics-{}", Uuid::new_v4()));
        std::fs::create_dir(&path).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
        Self(path)
    }
    fn root(&self) -> String {
        self.0.join("private-artifacts").to_str().unwrap().into()
    }
    fn path(&self, r: &RetainedDiagnostic) -> PathBuf {
        Path::new(&self.root())
            .join(format!("{}-{}", r.attempt_id, r.epoch))
            .join(format!("retention-{}.json", r.operation_id))
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
fn decision() -> RetainedDiagnostic {
    let attempt_id = Uuid::new_v4();
    let operation_id = Uuid::new_v4();
    let authorized_by = Uuid::new_v4();
    RetainedDiagnostic {
        attempt_id,
        operation_id,
        epoch: 7,
        resource_id: "box-stopped-123".into(),
        authorized_by,
        retain_hours: 12,
        delete_after: "2026-10-25T12:00:00Z".into(),
        receipt: None,
        manifest: json!({
            "attempt_id":attempt_id,"operation_id":operation_id,"epoch":7,"resource_id":"box-stopped-123",
            "authorized_by":authorized_by,"retain_hours":12,"delete_after":"2026-10-25T12:00:00Z",
            "journal_watermark":42,"last_error":"worker said 'no'\nprivate diagnostic é","discard_uncollected":true,
        }),
    }
}
#[tokio::test]
async fn durable_diagnostic_receipt_binds_exact_private_manifest_bytes() {
    let scratch = Scratch::new();
    let record = decision();
    let receipt = persist_diagnostics(&Local, &scratch.root(), &record)
        .await
        .unwrap();
    let body = serde_json::to_vec(&record.manifest).unwrap();
    assert_eq!(std::fs::read(receipt.path()).unwrap(), body);
    assert_eq!(receipt.path(), scratch.path(&record).to_str().unwrap());
    assert_eq!(receipt.attempt_id(), record.attempt_id);
    assert_eq!(receipt.operation_id(), record.operation_id);
    assert_eq!(receipt.epoch(), record.epoch);
    assert_eq!(receipt.sha256(), format!("{:x}", Sha256::digest(&body)));
    assert_eq!(receipt.bytes(), body.len() as u64);
    assert_eq!(
        std::fs::metadata(receipt.path()).unwrap().mode() & 0o777,
        0o600
    );
    assert_eq!(
        std::fs::metadata(scratch.path(&record).parent().unwrap())
            .unwrap()
            .mode()
            & 0o777,
        0o700
    );
}
#[tokio::test]
async fn identical_retained_decision_is_idempotent_with_its_recorded_receipt() {
    let scratch = Scratch::new();
    let mut record = decision();
    let first = persist_diagnostics(&Local, &scratch.root(), &record)
        .await
        .unwrap();
    record.receipt = Some(serde_json::to_value(&first).unwrap());
    let again = persist_diagnostics(&Local, &scratch.root(), &record)
        .await
        .unwrap();
    assert_eq!(
        serde_json::to_value(first).unwrap(),
        serde_json::to_value(again).unwrap()
    );
}
#[tokio::test]
async fn corrupted_or_changed_existing_metadata_is_never_overwritten() {
    let scratch = Scratch::new();
    let mut record = decision();
    let receipt = persist_diagnostics(&Local, &scratch.root(), &record)
        .await
        .unwrap();
    record.manifest["last_error"] = json!("different decision bytes");
    assert!(
        persist_diagnostics(&Local, &scratch.root(), &record)
            .await
            .is_err()
    );
    let corrupt = b"corrupted retained manifest";
    std::fs::write(receipt.path(), corrupt).unwrap();
    assert!(
        persist_diagnostics(&Local, &scratch.root(), &record)
            .await
            .is_err()
    );
    assert_eq!(std::fs::read(receipt.path()).unwrap(), corrupt);
}
#[tokio::test]
async fn symlinked_manifest_or_artifact_ancestor_is_refused() {
    let scratch = Scratch::new();
    let record = decision();
    let receipt = persist_diagnostics(&Local, &scratch.root(), &record)
        .await
        .unwrap();
    let outside = scratch.0.join("outside");
    std::fs::write(&outside, b"outside must survive").unwrap();
    std::fs::remove_file(receipt.path()).unwrap();
    symlink(&outside, receipt.path()).unwrap();
    assert!(
        persist_diagnostics(&Local, &scratch.root(), &record)
            .await
            .is_err()
    );
    assert_eq!(std::fs::read(&outside).unwrap(), b"outside must survive");
    let other = Scratch::new();
    symlink(&scratch.0, Path::new(&other.root())).unwrap();
    assert!(
        persist_diagnostics(&Local, &other.root(), &decision())
            .await
            .is_err()
    );
}
#[tokio::test]
async fn diagnostic_identity_size_and_recorded_path_must_match_before_receipt() {
    let scratch = Scratch::new();
    let mut record = decision();
    let receipt = persist_diagnostics(&Local, &scratch.root(), &record)
        .await
        .unwrap();
    let saved = record.manifest.clone();
    for (key, value) in [
        ("attempt_id", json!(Uuid::new_v4())),
        ("operation_id", json!(Uuid::new_v4())),
        ("epoch", json!(8)),
        ("resource_id", json!("different-resource")),
    ] {
        record.manifest = saved.clone();
        record.manifest[key] = value;
        assert!(
            persist_diagnostics(&Local, &scratch.root(), &record)
                .await
                .is_err(),
            "mismatched {key} accepted"
        );
    }
    record.manifest = saved.clone();
    record.manifest["oversized"] = json!("x".repeat(65536));
    assert!(
        persist_diagnostics(&Local, &scratch.root(), &record)
            .await
            .is_err()
    );
    record.manifest = saved;
    let mut wrong = serde_json::to_value(receipt).unwrap();
    wrong["path"] = json!("/different/path.json");
    record.receipt = Some(wrong);
    assert!(
        persist_diagnostics(&Local, &scratch.root(), &record)
            .await
            .is_err()
    );
}
struct Failed(bool);
#[async_trait::async_trait]
impl IntegrationExecutor for Failed {
    async fn execute(&self, _: &str, _: Duration) -> Result<CommandResult> {
        if self.0 {
            Err(Error::Host("lost external reply".into()))
        } else {
            Ok(CommandResult {
                status: Some(1),
                stdout: Vec::new(),
                stderr: b"private diagnostic details".to_vec(),
            })
        }
    }
}
#[tokio::test]
async fn unsuccessful_or_lost_executor_reply_never_produces_a_receipt() {
    let scratch = Scratch::new();
    let record = decision();
    persist_diagnostics(&Local, &scratch.root(), &record)
        .await
        .unwrap();
    for failed in [false, true] {
        let error = persist_diagnostics(&Failed(failed), &scratch.root(), &record)
            .await
            .unwrap_err();
        assert!(!error.to_string().contains("private diagnostic details"));
    }
}

#[tokio::test]
async fn a_full_64_kib_manifest_fits_the_machine_command_bound() {
    let scratch = Scratch::new();
    let mut record = decision();
    record.manifest["padding"] = json!("");
    let overhead = serde_json::to_vec(&record.manifest).unwrap().len();
    record.manifest["padding"] = json!("'".repeat(65536 - overhead));
    let body = serde_json::to_vec(&record.manifest).unwrap();
    assert_eq!(body.len(), 65536);
    let receipt = persist_diagnostics(&Local, &scratch.root(), &record)
        .await
        .unwrap();
    assert_eq!(receipt.bytes(), 65536);
    assert_eq!(std::fs::read(receipt.path()).unwrap(), body);
}

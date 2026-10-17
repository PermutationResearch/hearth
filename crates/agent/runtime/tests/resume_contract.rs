use std::{
    fs,
    path::PathBuf,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc,
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use hearth_agent_runtime::resume::{
    ArtifactLocator, CompactionCheckpoint, EffectCheckpoint, EffectDisposition, FileResumeStore,
    InMemoryResumeStore, PrincipalScope, ResumeClaimError, ResumeClock, ResumeLeasePolicy,
    ResumeStore, ResumeStoreError, SessionCheckpoint, WorkspaceFingerprint,
};
use serde_json::json;

fn sha(byte: char) -> String {
    format!("sha256:{}", byte.to_string().repeat(64))
}

fn checkpoint() -> SessionCheckpoint {
    SessionCheckpoint::new(
        "session-a",
        vec![json!({"role":"user","content":"inspect"})],
        7,
        WorkspaceFingerprint {
            git_head: "2c1570e".into(),
            dirty_paths: vec!["src/lib.rs".into()],
            worktree_id: "worktree-a".into(),
            digest: sha('a'),
        },
        PrincipalScope {
            company_id: "company-a".into(),
            principal: "agent-a".into(),
            capabilities: vec!["company_os:tasks".into()],
        },
        sha('b'),
        CompactionCheckpoint {
            generation: 2,
            source_item_count: 10,
            retained_item_count: 4,
            dropped_digest: sha('c'),
            recall_artifacts: vec![ArtifactLocator {
                id: "tool-output-1".into(),
                digest: sha('d'),
                locator: "artifact://tool-output-1".into(),
            }],
        },
        vec![EffectCheckpoint::completed(
            "call-1",
            "workspace_read",
            sha('e'),
            "result-1",
        )],
    )
    .expect("valid checkpoint")
}

fn temporary_store_path(test_name: &str) -> PathBuf {
    std::env::temp_dir().join(format!(
        "hsm-resume-{test_name}-{}-{}.json",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system clock after epoch")
            .as_nanos()
    ))
}

fn cleanup_store(path: &PathBuf) {
    let _ = fs::remove_file(path);
    let lock_path = path.with_extension(format!(
        "{}lock",
        path.extension()
            .and_then(|value| value.to_str())
            .map_or(String::new(), |value| format!("{value}."))
    ));
    let _ = fs::remove_file(lock_path);
}

#[derive(Debug)]
struct TestClock(AtomicU64);

impl TestClock {
    fn new(now_ms: u64) -> Self {
        Self(AtomicU64::new(now_ms))
    }

    fn set(&self, now_ms: u64) {
        self.0.store(now_ms, Ordering::SeqCst);
    }
}

impl ResumeClock for TestClock {
    fn now_ms(&self) -> u64 {
        self.0.load(Ordering::SeqCst)
    }
}

#[test]
fn continuation_is_prefix_preserving_and_generation_fenced() {
    let base = checkpoint();
    let continued = base
        .continue_with(
            vec![json!({"role":"assistant","content":"done"})],
            8,
            Vec::new(),
        )
        .expect("continue checkpoint");

    assert_eq!(
        &continued.transcript[..base.transcript.len()],
        &base.transcript
    );
    assert_eq!(continued.generation, base.generation + 1);
    assert_eq!(
        continued.parent.as_ref().unwrap().checkpoint_digest,
        base.checkpoint_digest
    );
    continued
        .validate()
        .expect("continued checkpoint validates");
}

#[test]
fn completed_effects_are_replayed_and_ambiguous_effects_reconcile() {
    let completed = checkpoint();
    let completed_plan = completed.recovery_plan().expect("recovery plan");
    assert_eq!(
        completed_plan.effects[0].disposition,
        EffectDisposition::ReplayCompleted
    );

    let mut ambiguous = checkpoint();
    ambiguous.effects = vec![EffectCheckpoint::claimed(
        "call-2",
        "workspace_write",
        sha('f'),
        true,
    )];
    ambiguous.reseal().expect("reseal altered fixture");
    let ambiguous_plan = ambiguous.recovery_plan().expect("recovery plan");
    assert_eq!(
        ambiguous_plan.effects[0].disposition,
        EffectDisposition::RequiresReconciliation
    );
    assert!(ambiguous_plan.blocked_on_reconciliation);
}

#[test]
fn fork_and_recovery_are_deterministic() {
    let base = checkpoint();
    let fork_a = base.fork("session-b").expect("fork");
    let fork_b = base.fork("session-b").expect("fork");
    assert_eq!(fork_a, fork_b);
    assert_eq!(fork_a.checkpoint_digest, fork_b.checkpoint_digest);
    assert_eq!(base.recovery_plan().unwrap(), base.recovery_plan().unwrap());
}

#[test]
fn tampered_checkpoint_is_invalid() {
    let mut value = checkpoint();
    value
        .transcript
        .push(json!({"role":"user","content":"tampered"}));
    let error = value.validate().expect_err("digest must detect mutation");
    assert!(error.to_string().contains("checkpoint digest"));
}

#[tokio::test]
async fn resume_claim_is_consume_once_but_idempotent_for_the_same_consumer() {
    let store = Arc::new(InMemoryResumeStore::default());
    let checkpoint = checkpoint();
    store
        .save(checkpoint.clone(), None)
        .await
        .expect("save checkpoint");

    let first = store
        .claim(&checkpoint.session_id, checkpoint.generation, "worker-a")
        .await
        .expect("first claim");
    let replay = store
        .claim(&checkpoint.session_id, checkpoint.generation, "worker-a")
        .await
        .expect("same consumer receives the same claim");
    assert_eq!(first, replay);

    let error = store
        .claim(&checkpoint.session_id, checkpoint.generation, "worker-b")
        .await
        .expect_err("second consumer must be fenced");
    assert!(matches!(error, ResumeClaimError::AlreadyClaimed { .. }));
}

#[tokio::test]
async fn expired_claim_can_be_taken_over_and_fences_the_old_owner() {
    let clock = Arc::new(TestClock::new(1_000));
    let policy = ResumeLeasePolicy::with_clock(Duration::from_millis(100), clock.clone())
        .expect("valid lease policy");
    let store = InMemoryResumeStore::with_lease_policy(policy);
    let base = checkpoint();
    store.save(base.clone(), None).await.unwrap();

    let abandoned = store
        .claim(&base.session_id, base.generation, "worker-a")
        .await
        .unwrap();
    clock.set(1_101);
    let takeover = store
        .claim(&base.session_id, base.generation, "worker-b")
        .await
        .expect("an expired lease is reclaimable");
    assert_eq!(takeover.consumer_id, "worker-b");
    assert!(takeover.lease_generation > abandoned.lease_generation);
    assert_ne!(takeover.consume_once_token, abandoned.consume_once_token);

    let next = base
        .continue_with(
            vec![json!({"role":"assistant","content":"recovered"})],
            8,
            Vec::new(),
        )
        .unwrap();
    assert!(matches!(
        store.complete(&abandoned, next.clone()).await.unwrap_err(),
        ResumeStoreError::InvalidClaim
    ));
    store.complete(&takeover, next.clone()).await.unwrap();
    assert_eq!(store.load("session-a").await.unwrap(), Some(next));
}

#[tokio::test]
async fn active_owner_can_renew_only_the_exact_current_lease() {
    let clock = Arc::new(TestClock::new(2_000));
    let policy = ResumeLeasePolicy::with_clock(Duration::from_millis(100), clock.clone())
        .expect("valid lease policy");
    let store = InMemoryResumeStore::with_lease_policy(policy);
    let base = checkpoint();
    store.save(base.clone(), None).await.unwrap();
    let first = store
        .claim(&base.session_id, base.generation, "worker-a")
        .await
        .unwrap();

    clock.set(2_050);
    let renewed = store.renew(&first).await.expect("active lease renews");
    assert_eq!(renewed.lease_generation, first.lease_generation + 1);
    assert_eq!(renewed.lease_expires_at_ms, 2_150);
    assert_ne!(renewed.consume_once_token, first.consume_once_token);
    assert!(matches!(
        store.renew(&first).await.unwrap_err(),
        ResumeClaimError::InvalidClaim
    ));
}

#[tokio::test]
async fn completion_requires_the_exact_current_lease_token() {
    let store = InMemoryResumeStore::default();
    let base = checkpoint();
    store.save(base.clone(), None).await.unwrap();
    let claim = store
        .claim(&base.session_id, base.generation, "worker-a")
        .await
        .unwrap();
    let next = base
        .continue_with(
            vec![json!({"role":"assistant","content":"done"})],
            8,
            Vec::new(),
        )
        .unwrap();
    let mut forged = claim.clone();
    forged.consume_once_token = sha('0');

    assert!(matches!(
        store.complete(&forged, next.clone()).await.unwrap_err(),
        ResumeStoreError::InvalidClaim
    ));
    store.complete(&claim, next.clone()).await.unwrap();
    assert_eq!(store.load("session-a").await.unwrap(), Some(next));
}

#[tokio::test]
async fn resume_completion_is_atomic_and_rejects_a_stale_generation() {
    let store = InMemoryResumeStore::default();
    let base = checkpoint();
    store.save(base.clone(), None).await.unwrap();
    let claim = store
        .claim(&base.session_id, base.generation, "worker-a")
        .await
        .unwrap();
    let next = base
        .continue_with(
            vec![json!({"role":"assistant","content":"ok"})],
            8,
            Vec::new(),
        )
        .unwrap();
    store.complete(&claim, next.clone()).await.unwrap();
    assert_eq!(store.load("session-a").await.unwrap().unwrap(), next);
    assert!(matches!(
        store.renew(&claim).await.unwrap_err(),
        ResumeClaimError::InvalidClaim
    ));

    let stale = store
        .claim("session-a", base.generation, "worker-c")
        .await
        .expect_err("old generation is no longer resumable");
    assert!(matches!(stale, ResumeClaimError::GenerationMismatch { .. }));
}

#[tokio::test]
async fn file_store_persists_across_reconstruction() {
    let path = temporary_store_path("reconstruct");
    let base = checkpoint();
    FileResumeStore::new(&path)
        .unwrap()
        .save(base.clone(), None)
        .await
        .unwrap();

    let reconstructed = FileResumeStore::new(&path).unwrap();
    assert_eq!(reconstructed.load("session-a").await.unwrap(), Some(base));
    cleanup_store(&path);
}

#[tokio::test]
async fn file_store_reconstruction_preserves_and_renews_the_exact_lease() {
    let path = temporary_store_path("lease-reconstruct");
    let clock = Arc::new(TestClock::new(3_000));
    let policy = ResumeLeasePolicy::with_clock(Duration::from_millis(100), clock.clone())
        .expect("valid lease policy");
    let first_store = FileResumeStore::with_lease_policy(&path, policy.clone()).unwrap();
    let base = checkpoint();
    first_store.save(base.clone(), None).await.unwrap();
    let first = first_store
        .claim(&base.session_id, base.generation, "worker-a")
        .await
        .unwrap();

    let reconstructed = FileResumeStore::with_lease_policy(&path, policy).unwrap();
    assert_eq!(
        reconstructed
            .claim(&base.session_id, base.generation, "worker-a")
            .await
            .unwrap(),
        first
    );
    clock.set(3_050);
    let renewed = reconstructed.renew(&first).await.unwrap();
    assert_eq!(renewed.lease_generation, first.lease_generation + 1);
    assert_eq!(renewed.lease_expires_at_ms, 3_150);

    let reopened = FileResumeStore::with_lease_policy(
        &path,
        ResumeLeasePolicy::with_clock(Duration::from_millis(100), clock).unwrap(),
    )
    .unwrap();
    assert_eq!(
        reopened
            .claim(&base.session_id, base.generation, "worker-a")
            .await
            .unwrap(),
        renewed
    );
    cleanup_store(&path);
}

#[tokio::test]
async fn expired_file_claim_cannot_complete_and_does_not_corrupt_a_later_save() {
    let path = temporary_store_path("expired-save");
    let clock = Arc::new(TestClock::new(4_000));
    let policy = ResumeLeasePolicy::with_clock(Duration::from_millis(100), clock.clone())
        .expect("valid lease policy");
    let store = FileResumeStore::with_lease_policy(&path, policy.clone()).unwrap();
    let base = checkpoint();
    store.save(base.clone(), None).await.unwrap();
    let expired = store
        .claim(&base.session_id, base.generation, "worker-a")
        .await
        .unwrap();
    let next = base
        .continue_with(
            vec![json!({"role":"assistant","content":"later"})],
            8,
            Vec::new(),
        )
        .unwrap();

    clock.set(4_101);
    assert!(matches!(
        store.complete(&expired, next.clone()).await.unwrap_err(),
        ResumeStoreError::LeaseExpired
    ));
    store
        .save(next.clone(), Some(base.generation))
        .await
        .unwrap();

    let reconstructed = FileResumeStore::with_lease_policy(&path, policy).unwrap();
    assert_eq!(reconstructed.load("session-a").await.unwrap(), Some(next));
    cleanup_store(&path);
}

#[tokio::test]
async fn file_store_claim_is_cross_instance_consume_once_and_idempotent() {
    let path = temporary_store_path("claim");
    let first_store = FileResumeStore::new(&path).unwrap();
    let second_store = FileResumeStore::new(&path).unwrap();
    let base = checkpoint();
    first_store.save(base.clone(), None).await.unwrap();

    let first = first_store.claim("session-a", 1, "worker-a").await.unwrap();
    assert_eq!(
        second_store
            .claim("session-a", 1, "worker-a")
            .await
            .unwrap(),
        first
    );
    assert!(matches!(
        second_store
            .claim("session-a", 1, "worker-b")
            .await
            .unwrap_err(),
        ResumeClaimError::AlreadyClaimed { .. }
    ));
    cleanup_store(&path);
}

#[tokio::test]
async fn file_store_completion_is_atomic_and_generation_fenced() {
    let path = temporary_store_path("completion");
    let first_store = FileResumeStore::new(&path).unwrap();
    let second_store = FileResumeStore::new(&path).unwrap();
    let base = checkpoint();
    first_store.save(base.clone(), None).await.unwrap();
    let claim = first_store
        .claim("session-a", base.generation, "worker-a")
        .await
        .unwrap();
    let next = base
        .continue_with(
            vec![json!({"role":"assistant","content":"ok"})],
            8,
            Vec::new(),
        )
        .unwrap();
    second_store.complete(&claim, next.clone()).await.unwrap();

    assert_eq!(first_store.load("session-a").await.unwrap(), Some(next));
    assert!(matches!(
        first_store
            .claim("session-a", base.generation, "worker-c")
            .await
            .unwrap_err(),
        ResumeClaimError::GenerationMismatch { .. }
    ));
    cleanup_store(&path);
}

#[tokio::test]
async fn file_store_rejects_corrupt_or_partial_state() {
    let path = temporary_store_path("corrupt");
    fs::write(&path, b"{\"checkpoints\":[").unwrap();
    let store = FileResumeStore::new(&path).unwrap();
    assert!(matches!(
        store.load("session-a").await.unwrap_err(),
        ResumeStoreError::StoreUnavailable
    ));

    fs::write(&path, b"").unwrap();
    assert!(matches!(
        store.load("session-a").await.unwrap_err(),
        ResumeStoreError::StoreUnavailable
    ));
    cleanup_store(&path);
}

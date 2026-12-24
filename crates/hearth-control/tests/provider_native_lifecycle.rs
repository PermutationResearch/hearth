#![cfg(feature = "synthetic-provider")]
use crate::common;
#[path = "provider_native/common.rs"]
mod fixture;
use ed25519_dalek::SigningKey;
use fixture::*;
use hearth_control::native_transport::{NativeTransportVerifier, VerifiedCleanup};
use hearth_control::threads::{ProviderObservation, ProviderSessions, SessionLease, SessionScope};
use hearth_guest_session::*;
use hearth_provider_registry::*;
use serde_json::json;
use sha2::{Digest, Sha256};
use std::time::Duration;
use uuid::Uuid;

fn native_registry() -> ProviderRegistry {
    ProviderRegistry::with_native_installations(vec![NativeInstallation {
        provider: ProviderId::Codex,
        platform: Platform::LINUX_AARCH64,
        name: "native-lifecycle-fixture".into(),
        manifest_sha256: "ab".repeat(32),
    }])
    .unwrap()
}
async fn native_fixture() -> Fixture {
    fixture_for(native_registry(), ProviderId::Codex).await
}

fn binding(l: &SessionLease) -> LaunchBinding {
    binding_for(l.scope())
}
fn binding_for(s: &SessionScope) -> LaunchBinding {
    LaunchBinding {
        team: s.team,
        person: s.person,
        machine: s.machine,
        thread: s.thread,
        run: s.run,
        epoch: s.epoch as u64,
        uid: GuestUid::new(s.uid as u32).unwrap(),
        login: s.login.clone(),
        workspace: s.workspace.clone(),
        state_directory: format!("/home/{}/.local/state/hearth/{}", s.login, s.run),
        artifact: Artifact {
            name: "native-lifecycle-fixture".into(),
            sha256: "ab".repeat(32),
        },
        policy_sha256: PolicySnapshot::new("policy-v1", CapabilitySet::all())
            .unwrap()
            .digest()
            .trim_start_matches("sha256:")
            .into(),
        model_route: s.model_route.clone(),
    }
}
async fn explicit_continuation(f: &Fixture) {
    let mut client = f.db.connect().await;
    let tx = client.transaction().await.unwrap();
    for (kind, actor, user, payload) in [
        (
            "turn.failed",
            "system",
            None,
            json!({"error":"old native attempt requires reconciliation"}),
        ),
        (
            "user.message",
            "user",
            Some(f.person),
            json!({"text":"Continue explicitly with a fresh session; do not replay uncertain effects."}),
        ),
        ("turn.started", "system", None, json!({})),
    ] {
        let machine_seq: i64 = tx
            .query_one(
                "UPDATE machine_event_counters SET seq=seq+1 WHERE machine_id=$1 RETURNING seq",
                &[&f.machine],
            )
            .await
            .unwrap()
            .get(0);
        tx.execute("INSERT INTO thread_events(thread_id,seq,machine_id,machine_seq,actor_kind,actor_user,kind,payload) VALUES($1,(SELECT max(seq)+1 FROM thread_events WHERE thread_id=$1),$2,$3,$4,$5,$6,$7)",&[&f.thread,&f.machine,&machine_seq,&actor,&user,&kind,&payload]).await.unwrap();
    }
    tx.commit().await.unwrap();
}

fn key() -> SigningKey {
    SigningKey::from_bytes(&[71; 32])
}
fn fingerprint() -> String {
    format!("{:x}", Sha256::digest(key().verifying_key().as_bytes()))
}
fn cleanup(binding: &LaunchBinding, boot: Uuid) -> VerifiedCleanup {
    cleanup_with_key(binding, boot, &key())
}
fn cleanup_with_key(binding: &LaunchBinding, boot: Uuid, key: &SigningKey) -> VerifiedCleanup {
    let now = unix() as u64;
    let pending =
        NativeTransportVerifier::new(binding.machine, boot, key.verifying_key().to_bytes())
            .unwrap()
            .challenge(binding.clone(), now)
            .unwrap();
    let handle: SessionHandle = serde_json::from_value(
        json!({"thread":binding.thread,"run":binding.run,"epoch":binding.epoch}),
    )
    .unwrap();
    let claims = RootReceiptClaims {
        version: 1,
        machine: binding.machine,
        boot_id: boot,
        binding: binding.clone(),
        handle: handle.clone(),
        challenge: pending.challenge().clone(),
        issued_at: now,
        payload: RootReceiptPayload::Stopped {
            report: ExitReport {
                handle,
                unit: format!(
                    "hearth-provider-test-{}-e{}.service",
                    binding.run.simple(),
                    binding.epoch
                ),
                status: Status::Stopped,
                local_exit: None,
                stderr_bytes: 0,
                cleanup: CleanupReport {
                    cgroup_empty: true,
                    leader_reaped: true,
                    ipc_closed: true,
                },
            },
        },
    };
    let receipt = SignedRootReceipt::sign(claims, key).unwrap();
    pending
        .verify_cleanup(&serde_json::to_vec(&receipt).unwrap(), now)
        .unwrap()
}
#[tokio::test]
async fn launch_identity_is_pinned_to_exact_native_artifact_scope_boot_and_key() {
    let f = native_fixture().await;
    let lease = f.store.begin(f.thread).await.unwrap();
    assert_eq!(
        (
            lease.scope().person,
            lease.scope().machine,
            lease.scope().team
        ),
        (f.person, f.machine, f.team)
    );
    let b = binding(&lease);
    let boot = Uuid::new_v4();
    f.store
        .record_launch(&lease, &b, boot, &fingerprint())
        .await
        .expect("native launch identity must be durably pinned");
    f.store
        .record_launch(&lease, &b, boot, &fingerprint())
        .await
        .unwrap();
    let mut wrong = b.clone();
    wrong.artifact.sha256 = "cd".repeat(32);
    assert!(
        f.store
            .record_launch(&lease, &wrong, boot, &fingerprint())
            .await
            .is_err()
    );
    assert!(
        f.store
            .record_launch(&lease, &b, Uuid::new_v4(), &fingerprint())
            .await
            .is_err()
    );
    assert!(
        f.store
            .record_launch(&lease, &b, boot, &"cc".repeat(32))
            .await
            .is_err()
    );
}
#[tokio::test]
async fn only_verified_pinned_cleanup_allows_next_epoch_and_preserves_history() {
    let f = native_fixture().await;
    let lease = f.store.begin(f.thread).await.unwrap();
    let b = binding(&lease);
    let boot = Uuid::new_v4();
    f.store
        .record_launch(&lease, &b, boot, &fingerprint())
        .await
        .unwrap();
    f.store
        .interrupt(&lease, "fixture transport loss")
        .await
        .unwrap();
    assert!(f.store.begin(f.thread).await.is_err());
    let wrong = cleanup(&b, Uuid::new_v4());
    assert!(f.store.record_cleanup(&wrong).await.is_err());
    let wrong_key = cleanup_with_key(&b, boot, &SigningKey::from_bytes(&[72; 32]));
    assert!(
        f.store.record_cleanup(&wrong_key).await.is_err(),
        "private verified type alone cannot substitute an un-enrolled key"
    );

    let proof = cleanup(&b, boot);
    f.store
        .record_cleanup(&proof)
        .await
        .expect("verified cleanup must retire the old epoch");
    f.store.record_cleanup(&proof).await.unwrap();
    assert!(
        f.store.begin(f.thread).await.is_err(),
        "cleanup alone cannot replay the old open human turn"
    );
    explicit_continuation(&f).await;
    let next = f.store.begin(f.thread).await.unwrap();
    assert_eq!(next.scope().epoch, 2);
    assert_ne!(next.scope().run, lease.scope().run);
    assert!(f.store.renew(&lease).await.is_err());
    let count: i64 =
        f.db.connect()
            .await
            .query_one(
                "SELECT count(*) FROM provider_runtime_sessions WHERE thread_id=$1",
                &[&f.thread],
            )
            .await
            .unwrap()
            .get(0);
    assert_eq!(count, 2);
}
#[tokio::test]
async fn new_control_owner_can_only_reconcile_then_start_a_fresh_epoch_after_cleanup() {
    let f = native_fixture().await;
    let lease = f.store.begin(f.thread).await.unwrap();
    let b = binding(&lease);
    let boot = Uuid::new_v4();
    f.store
        .record_launch(&lease, &b, boot, &fingerprint())
        .await
        .unwrap();
    let registry = ProviderRegistry::with_native_installations(vec![NativeInstallation {
        provider: ProviderId::Codex,
        platform: Platform::LINUX_AARCH64,
        name: "native-lifecycle-fixture".into(),
        manifest_sha256: "ab".repeat(32),
    }])
    .unwrap();
    let takeover = ProviderSessions::new(
        f.db.pool.clone(),
        "new-control",
        registry,
        Duration::from_secs(30),
    )
    .unwrap();
    assert!(takeover.reconcile(f.thread, "not yet owner").await.is_err());
    f.db.connect().await.execute("UPDATE threads SET lease_owner='new-control',lease_expires_at=clock_timestamp()+interval '1 minute' WHERE id=$1",&[&f.thread]).await.unwrap();
    let context = takeover
        .reconcile(f.thread, "controlled restart")
        .await
        .expect("new current owner must fence and inspect the old session");
    assert_eq!(context.scope, *lease.scope());
    assert_eq!(context.state, "cleanup_uncertain");
    assert_eq!(context.launch.unwrap().binding, b);
    assert!(takeover.begin(f.thread).await.is_err());
    assert!(f.store.renew(&lease).await.is_err());
    takeover.record_cleanup(&cleanup(&b, boot)).await.unwrap();
    assert!(
        takeover.begin(f.thread).await.is_err(),
        "a new owner still needs an explicit fresh human turn"
    );
    explicit_continuation(&f).await;
    let next = takeover.begin(f.thread).await.unwrap();
    assert_eq!(next.scope().epoch, 2);
}

async fn schema23_fixture() -> Fixture {
    let previous = &hearth_control::db::MIGRATIONS[..23];
    assert_eq!(previous.last().unwrap().version, 23);
    fixture_with_migrations(native_registry(), ProviderId::Codex, previous).await
}
async fn stored_session(f: &Fixture, session: Uuid) -> serde_json::Value {
    f.db.connect()
        .await
        .query_one(
            "SELECT to_jsonb(s) FROM provider_runtime_sessions s WHERE id=$1",
            &[&session],
        )
        .await
        .unwrap()
        .get(0)
}
async fn retained_observation(f: &Fixture, session: Uuid, event: &str) -> serde_json::Value {
    f.db.connect().await.query_one(
        "SELECT jsonb_build_object('observation',to_jsonb(o),'journal',to_jsonb(e)) FROM provider_runtime_observations o JOIN thread_events e ON e.thread_id=o.thread_id AND e.seq=o.journal_seq WHERE o.session_id=$1 AND o.event_id=$2",
        &[&session, &event],
    ).await.unwrap().get(0)
}

/// Whether `after` holds every column of the row `before` with the same
/// value. Later migrations add columns; none may change an old one.
fn kept(before: &serde_json::Value, after: &serde_json::Value) -> bool {
    before
        .as_object()
        .expect("a row")
        .iter()
        .all(|(column, value)| after.get(column) == Some(value))
}
fn history_kept(before: &serde_json::Value, after: &serde_json::Value) -> bool {
    kept(&before["observation"], &after["observation"])
        && kept(&before["journal"], &after["journal"])
}

/// The versions `migrate` applies to a schema-23 database: 24, then every
/// later one.
fn after_schema23() -> Vec<i32> {
    hearth_control::db::MIGRATIONS[23..]
        .iter()
        .map(|m| m.version)
        .collect()
}

/// Append to the fixture thread's journal as every binary does: the
/// machine's next number, then the thread's.
async fn append(
    c: &tokio_postgres::Client,
    f: &Fixture,
    kind: &str,
    payload: serde_json::Value,
) -> i64 {
    let machine_seq: i64 = c
        .query_one(
            "UPDATE machine_event_counters SET seq=seq+1 WHERE machine_id=$1 RETURNING seq",
            &[&f.machine],
        )
        .await
        .unwrap()
        .get(0);
    c.query_one("INSERT INTO thread_events(thread_id,seq,machine_id,machine_seq,actor_kind,kind,payload) VALUES($1,(SELECT max(seq)+1 FROM thread_events WHERE thread_id=$1),$2,$3,'system',$4,$5) RETURNING seq",&[&f.thread,&f.machine,&machine_seq,&kind,&payload]).await.unwrap().get(0)
}

/// An active session as the schema-23 binary left it: the row and the
/// `provider.session.started` event its `begin` wrote, then one observation
/// with its journal event. Written as rows because today's binary cannot
/// write them: it no longer runs against schema 23 (it locks a thread
/// through migration 33's `predecessor_thread_id`, and `db::check_current`
/// refuses an older schema).
async fn schema23_session(
    f: &Fixture,
    event_id: &str,
    observation: ProviderObservation,
) -> SessionScope {
    let c = f.db.connect().await;
    let binding: serde_json::Value = c
        .query_one(
            "SELECT provider_binding FROM threads WHERE id=$1",
            &[&f.thread],
        )
        .await
        .unwrap()
        .get(0);
    let scope = SessionScope {
        thread: f.thread,
        team: f.team,
        machine: f.machine,
        person: f.person,
        login: "alice".into(),
        uid: 2000,
        workspace: "/home/alice/project".into(),
        provider: "codex".into(),
        model_route: "managed".into(),
        binding_digest: ProviderBinding::decode(&binding.to_string())
            .unwrap()
            .digest()
            .into(),
        session: Uuid::new_v4(),
        run: Uuid::new_v4(),
        // The fixture's `turn.started`.
        run_seq: 2,
        epoch: 1,
    };
    c.execute(
        "INSERT INTO provider_runtime_sessions
            (id, thread_id, team_id, machine_id, person_id, login, uid, workspace,
             provider, model_route, binding_digest, binding_snapshot, run_id, run_seq,
             epoch, owner, expires_at)
         VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,'control-tests',
                 clock_timestamp()+interval '30 seconds')",
        &[
            &scope.session,
            &scope.thread,
            &scope.team,
            &scope.machine,
            &scope.person,
            &scope.login,
            &scope.uid,
            &scope.workspace,
            &scope.provider,
            &scope.model_route,
            &scope.binding_digest,
            &binding,
            &scope.run,
            &scope.run_seq,
            &scope.epoch,
        ],
    )
    .await
    .unwrap();
    append(&c, f, "provider.session.started", json!({ "scope": scope })).await;
    let payload = serde_json::to_value(&observation).unwrap();
    let digest = format!(
        "sha256:{:x}",
        Sha256::digest(serde_json::to_vec(&payload).unwrap())
    );
    let (kind, mut journal) = match observation {
        ProviderObservation::AssistantMessage { text } => (
            "assistant.message",
            json!({"text":text,"truncated":false,"tool_calls":[]}),
        ),
        ProviderObservation::ToolUpdate {
            call_id,
            title,
            status,
        } => (
            "provider.tool.update",
            json!({"call_id":call_id,"title":title,"reported_status":status,"verification":"not_verified"}),
        ),
        ProviderObservation::AttemptEnded { .. } => unreachable!("not a schema-23 seed"),
    };
    journal["provider_event"] = json!({
        "id": event_id, "session": scope.session, "run": scope.run, "epoch": scope.epoch,
        "provider": scope.provider, "binding_digest": scope.binding_digest,
    });
    let seq = append(&c, f, kind, journal).await;
    c.execute(
        "INSERT INTO provider_runtime_observations
             (session_id, thread_id, epoch, event_id, payload_digest, payload, journal_seq)
         VALUES ($1,$2,$3,$4,$5,$6,$7)",
        &[
            &scope.session,
            &scope.thread,
            &scope.epoch,
            &event_id,
            &digest,
            &payload,
            &seq,
        ],
    )
    .await
    .unwrap();
    scope
}

/// What a legacy session can never get, having no launch pin (pins came
/// with schema 24): a cleanup proof, even with a valid signature, and so a
/// new epoch, even after a fresh human turn.
async fn legacy_trust_is_refused(f: &Fixture, scope: &SessionScope) {
    assert!(
        f.store
            .record_cleanup(&cleanup(&binding_for(scope), Uuid::new_v4()))
            .await
            .is_err(),
        "even a valid signature cannot replace the missing original launch pin"
    );
    explicit_continuation(f).await;
    assert!(
        f.store.begin(f.thread).await.is_err(),
        "a fresh human turn cannot waive uncertain legacy cleanup"
    );
}

// An upgrade stops every instance before `migrate`
// (docs/operations/upgrade-and-rollback.md), so no process still holds a
// legacy session's lease afterwards: today's control plane meets it through
// `reconcile`.
#[tokio::test]
async fn populated_schema23_active_upgrade_retains_history_and_reconciles_without_trust() {
    let f = schema23_fixture().await;
    let scope = schema23_session(
        &f,
        "before-upgrade",
        ProviderObservation::AssistantMessage {
            text: "retained reported candidate".into(),
        },
    )
    .await;
    let old_row = stored_session(&f, scope.session).await;
    let old_history = retained_observation(&f, scope.session, "before-upgrade").await;
    let mut c = f.db.connect().await;
    assert_eq!(
        hearth_control::db::migrate(&mut c).await.unwrap(),
        after_schema23()
    );
    assert!(
        kept(&old_row, &stored_session(&f, scope.session).await),
        "the upgrade keeps the session row"
    );
    assert!(history_kept(
        &old_history,
        &retained_observation(&f, scope.session, "before-upgrade").await
    ));
    let context = f
        .store
        .reconcile(f.thread, "post-upgrade reconciliation")
        .await
        .unwrap();
    assert_eq!(context.scope, scope);
    assert_eq!(
        context.state, "cleanup_uncertain",
        "an active legacy session no process holds is uncertain"
    );
    assert!(
        context.launch.is_none(),
        "migration must not invent a trusted legacy launch"
    );
    legacy_trust_is_refused(&f, &scope).await;
    assert!(history_kept(
        &old_history,
        &retained_observation(&f, scope.session, "before-upgrade").await
    ));
}
#[tokio::test]
async fn populated_schema23_uncertain_upgrade_preserves_history_and_refuses_retroactive_trust() {
    let f = schema23_fixture().await;
    let scope = schema23_session(
        &f,
        "legacy-uncertain",
        ProviderObservation::ToolUpdate {
            call_id: "legacy-effect".into(),
            title: "reported legacy effect".into(),
            status: "running".into(),
        },
    )
    .await;
    // Seed the transition supported by schema23.
    f.db.connect().await.execute(
        "UPDATE provider_runtime_sessions SET state='cleanup_uncertain',interrupted_reason='legacy transport lost',updated_at=clock_timestamp() WHERE id=$1", &[&scope.session],
    ).await.unwrap();
    let before = stored_session(&f, scope.session).await;
    let history = retained_observation(&f, scope.session, "legacy-uncertain").await;
    let mut c = f.db.connect().await;
    assert_eq!(
        hearth_control::db::migrate(&mut c).await.unwrap(),
        after_schema23()
    );
    let upgraded = stored_session(&f, scope.session).await;
    assert!(
        kept(&before, &upgraded),
        "the upgrade keeps the session row"
    );
    assert!(history_kept(
        &history,
        &retained_observation(&f, scope.session, "legacy-uncertain").await
    ));
    let context = f
        .store
        .reconcile(f.thread, "post-upgrade reconciliation")
        .await
        .unwrap();
    assert_eq!(context.scope, scope);
    assert_eq!(context.state, "cleanup_uncertain");
    assert!(
        context.launch.is_none(),
        "migration must not invent a trusted legacy launch"
    );
    legacy_trust_is_refused(&f, &scope).await;
    assert_eq!(stored_session(&f, scope.session).await, upgraded);
    assert!(history_kept(
        &history,
        &retained_observation(&f, scope.session, "legacy-uncertain").await
    ));
}

#[tokio::test]
async fn unresolved_native_work_holds_every_sweeper_until_verified_cleanup() {
    use hearth_control::service::Control;
    let f = native_fixture().await;
    let lease = f.store.begin(f.thread).await.unwrap();
    let b = binding(&lease);
    let boot = Uuid::new_v4();
    f.store
        .record_launch(&lease, &b, boot, &fingerprint())
        .await
        .unwrap();
    let ticket = Uuid::new_v4();
    let c = f.db.connect().await;
    c.execute("UPDATE machines SET idle_stop_minutes=1,last_activity_at=clock_timestamp()-interval '1 hour',state_checked_at=clock_timestamp()-interval '1 hour' WHERE id=$1", &[&f.machine]).await.unwrap();
    c.execute("INSERT INTO machine_activity_leases(id,machine_id,holder,expires_at) VALUES($1,$2,'old-control',clock_timestamp()-interval '1 second')", &[&ticket,&f.machine]).await.unwrap();
    let first = Control::new(f.db.pool.clone(), common::FakeRpc::new());
    let second = Control::new(f.db.pool.clone(), common::FakeRpc::new());
    assert!(first.idle_sweep().await.unwrap().is_empty());
    assert!(second.idle_sweep().await.unwrap().is_empty());
    // Neither expiry nor deletion of a transport ticket is cleanup evidence.
    c.execute(
        "DELETE FROM machine_activity_leases WHERE id=$1",
        &[&ticket],
    )
    .await
    .unwrap();
    c.execute("UPDATE provider_runtime_sessions SET expires_at=clock_timestamp()-interval '1 second' WHERE id=$1", &[&lease.scope().session]).await.unwrap();
    assert!(second.idle_sweep().await.unwrap().is_empty());
    f.store
        .interrupt(&lease, "fixture transport lost")
        .await
        .unwrap();
    drop(first);
    let restarted = Control::new(f.db.pool.clone(), common::FakeRpc::new());
    assert!(restarted.idle_sweep().await.unwrap().is_empty());
    assert!(second.idle_sweep().await.unwrap().is_empty());
    assert!(!restarted.rpc().ops().iter().any(|op| op == "stop"));
    f.store.record_cleanup(&cleanup(&b, boot)).await.unwrap();
    second
        .rpc()
        .reply_next(json!({"machine":{"power":{"state":"stopped","last_stop":"clean"}}}));
    assert_eq!(second.idle_sweep().await.unwrap(), vec![f.machine]);
}

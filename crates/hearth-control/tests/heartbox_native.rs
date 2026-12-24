//! Native Heartbox behavior through the application lifecycle seam and real PostgreSQL.
use crate::common;

use common::harness::Harness;
use hearth_control::fleet::heartbox::{HeartboxConfig, HeartboxCreate, HeartboxHost, Ownership};
use hearth_control::fleet::integration::{ArtifactReceipt, Proposal, manifest_digest};
use hearth_control::fleet::store::{Attempt, FleetStore, NewFleet};
use hearth_control::principal::Principal;
use hearth_control::registry::Machine;
use hearth_control::tasks::{self, Actor, NewTask, Scope};
use serde_json::json;
use uuid::Uuid;

struct Fixture {
    h: Harness,
    user: Uuid,
    canonical: Uuid,
    attempt: Attempt,
    store: FleetStore,
}
impl Fixture {
    async fn new() -> Self {
        let h = Harness::new().await;
        let admin = h.login("root-admin").await;
        let alice = h.login("alice").await;
        for (uri, body, token) in [
            (
                "/api/v1/teams",
                json!({"slug":"heartbox","name":"Heartbox"}),
                admin.as_str(),
            ),
            (
                "/api/v1/teams/heartbox/members",
                json!({"email":"alice@example.test","role":"member"}),
                admin.as_str(),
            ),
            (
                "/api/v1/teams/heartbox/machines",
                json!({"name":"canonical","image":"ubuntu"}),
                alice.as_str(),
            ),
        ] {
            let (status, body, _) = h.call("POST", uri, Some(token), Some(body)).await;
            assert!(status.is_success(), "fixture {uri}: {status} {body}");
        }
        let mut c = h.db.connect().await;
        let user: Uuid = c
            .query_one("SELECT id FROM users WHERE oidc_subject='alice'", &[])
            .await
            .unwrap()
            .get(0);
        let row = c
            .query_one(
                "SELECT id,team_id FROM machines WHERE name='canonical'",
                &[],
            )
            .await
            .unwrap();
        let canonical: Uuid = row.get(0);
        let team: Uuid = row.get(1);
        let thread = Uuid::new_v4();
        c.execute("INSERT INTO threads(id,team_id,machine_id,started_by,title,model,profile_digest,workdir) VALUES($1,$2,$3,$4,'Coordinate','fixture','fixture','/home/alice/repo')",&[&thread,&team,&canonical,&user]).await.unwrap();
        let store = FleetStore::new(h.db.pool.clone());
        let who = Principal::User {
            id: user,
            instance_admin: false,
            via: hearth_control::principal::Via::Internal,
        };
        let run = store
            .create(
                &who,
                NewFleet {
                    coordinator: thread,
                    repo: "/home/alice/repo".into(),
                    target_ref: "refs/heads/main".into(),
                    verify: vec!["true".into()],
                    max_parallel: 2,
                    max_attempts: 2,
                    timeout_secs: 120,
                },
            )
            .await
            .unwrap();
        let tx = c.transaction().await.unwrap();
        let task = tasks::add(
            &tx,
            Scope {
                machine: canonical,
                team,
            },
            Actor::Person(user),
            NewTask {
                title: "Native worker",
                detail: "",
                blocked_by: &[],
                parent: None,
            },
        )
        .await
        .unwrap();
        tx.commit().await.unwrap();
        store
            .enqueue(&who, run, task, vec!["src".into()])
            .await
            .unwrap();
        let attempt = store
            .claim_next(run, Uuid::new_v4(), 300)
            .await
            .unwrap()
            .unwrap();
        let owner = Ownership {
            attempt: attempt.id,
            epoch: attempt.epoch,
        };
        store
            .reserve_environment(&attempt, "heartbox", &owner.name())
            .await
            .unwrap();
        drop(c);
        Self {
            h,
            user,
            canonical,
            attempt,
            store,
        }
    }
    fn create_request(&self) -> HeartboxCreate {
        HeartboxCreate {
            id: self.attempt.id,
            user: self.user,
            team: "heartbox".into(),
            config: HeartboxConfig {
                image: "ubuntu".into(),
                vcpus: 1,
                mem_mib: 128,
                disk_gib: None,
                region: None,
            },
        }
    }
    async fn create(&self) -> Machine {
        self.h.app.create(self.create_request()).await.unwrap()
    }
    async fn submit_receipt(&self) {
        let id = self.attempt.id.to_string();
        self.store
            .environment_ready(&self.attempt, &id, &id, &"a".repeat(40))
            .await
            .unwrap();
        let proposal = Proposal {
            task: Some(self.attempt.task),
            attempt: self.attempt.id,
            epoch: self.attempt.epoch,
            base: "a".repeat(40),
            head: "b".repeat(40),
            allowed_paths: self.attempt.paths.clone(),
        };
        let receipt = ArtifactReceipt {
            attempt: self.attempt.id,
            epoch: self.attempt.epoch,
            manifest_sha256: manifest_digest(&proposal).unwrap(),
            bundle_sha256: "a".repeat(64),
            bundle_bytes: 42,
            bundle_path: "/durable/heartbox.bundle".into(),
            receipt_path: "/durable/heartbox.json".into(),
        };
        self.store
            .submit(&self.attempt, &proposal, &receipt)
            .await
            .unwrap();
    }
    async fn authorize_delete(&self) {
        self.submit_receipt().await;
        let id = self.attempt.id.to_string();
        self.store
            .observe_stopped(&self.attempt, &id)
            .await
            .unwrap();
        self.store.begin_destroy(&self.attempt).await.unwrap();
    }
}

#[tokio::test]
async fn native_create_reserves_the_attempt_identity_and_never_replays_it() {
    let f = Fixture::new().await;
    let machine = f.create().await;
    assert_eq!(machine.id, f.attempt.id);
    assert_ne!(machine.id, f.canonical, "worker must be a separate machine");
    assert_eq!(machine.name, format!("hb-{}", f.attempt.id.simple()));
    let before =
        f.h.app
            .control
            .rpc()
            .calls()
            .iter()
            .filter(|call| call["op"] == "create")
            .count();
    assert!(
        f.h.app.create(f.create_request()).await.is_err(),
        "the same create identity must be reconciled, not replayed"
    );
    let after =
        f.h.app
            .control
            .rpc()
            .calls()
            .iter()
            .filter(|call| call["op"] == "create")
            .count();
    assert_eq!(
        before, after,
        "a duplicate reservation cannot send a second host create"
    );
}

#[tokio::test]
async fn native_create_refuses_an_unrelated_person_before_contacting_the_host() {
    let f = Fixture::new().await;
    let mut request = f.create_request();
    request.user = Uuid::new_v4();
    let before = f.h.app.control.rpc().calls().len();
    assert!(f.h.app.create(request).await.is_err());
    assert_eq!(
        before,
        f.h.app.control.rpc().calls().len(),
        "wrong-person requests cannot contact the host"
    );
}

#[tokio::test]
async fn native_observation_propagates_transport_failure_and_rejects_wrong_image() {
    let f = Fixture::new().await;
    let machine = f.create().await;
    f.h.app.control.rpc().fail_next("host unavailable");
    let error =
        f.h.app
            .observe(f.user, "heartbox", machine.id)
            .await
            .unwrap_err();
    assert!(
        error.to_string().contains("host unavailable"),
        "transport failure is not worker absence: {error}"
    );
    f.h.app.control.rpc().reply_next(json!([{"name":machine.host_machine_name,"image":"another-image","vcpus":1,"mem_mib":128,"power":{"state":"stopped"}}]));
    assert!(
        f.h.app
            .observe(f.user, "heartbox", machine.id)
            .await
            .is_err(),
        "inventory cannot rebind the reserved image"
    );
    assert!(
        f.h.app
            .observe(f.user, "heartbox", machine.id)
            .await
            .unwrap()
            .is_some()
    );
}

#[tokio::test]
async fn ordinary_machine_deletion_cannot_bypass_heartbox_artifact_preservation() {
    let f = Fixture::new().await;
    let machine = f.create().await;
    let who = Principal::User {
        id: f.user,
        instance_admin: false,
        via: hearth_control::principal::Via::Internal,
    };
    let error =
        f.h.app
            .control
            .delete_machine(&who, "heartbox", &machine.name)
            .await
            .unwrap_err();
    assert!(
        error.to_string().contains("durable artifact"),
        "deletion must explain the preservation requirement: {error}"
    );
    assert!(
        f.h.app
            .control
            .rpc()
            .host_machines()
            .contains(&machine.host_machine_name),
        "the worker disk must survive refused deletion"
    );
    assert!(
        f.h.app
            .observe(f.user, "heartbox", machine.id)
            .await
            .unwrap()
            .is_some()
    );
}

#[tokio::test]
async fn native_deletion_proves_host_absence_and_preserves_the_fleet_receipt() {
    let f = Fixture::new().await;
    let machine = f.create().await;
    f.authorize_delete().await;
    f.h.app
        .destroy(f.user, "heartbox", machine.id)
        .await
        .unwrap();
    assert!(
        !f.h.app
            .control
            .rpc()
            .host_machines()
            .contains(&machine.host_machine_name)
    );
    assert!(
        f.h.app
            .observe(f.user, "heartbox", machine.id)
            .await
            .unwrap()
            .is_none()
    );
    let c = f.h.db.connect().await;
    let row=c.query_one("SELECT (SELECT count(*) FROM machines WHERE id=$1),receipt IS NOT NULL FROM fleet_attempts WHERE id=$1",&[&machine.id]).await.unwrap();
    assert_eq!(
        row.get::<_, i64>(0),
        0,
        "catalog is retired after independent host absence"
    );
    assert!(
        row.get::<_, bool>(1),
        "deleting a native disk must retain its durable fleet receipt"
    );
}

#[tokio::test]
async fn a_cancelled_native_command_does_not_open_a_worker_or_canonical_tunnel() {
    use hearth_control::fleet::heartbox::HeartboxExecution;
    use std::time::Duration;
    use tokio::sync::watch;
    let f = Fixture::new().await;
    let machine = f.create().await;
    let before = f.h.app.control.rpc().calls().len();
    let (_held, mut cancel) = watch::channel(true);
    let output =
        f.h.app
            .execute(
                HeartboxExecution {
                    user: f.user,
                    team: "heartbox".into(),
                    resource: machine.id,
                    attempt: f.attempt.id,
                    login: "alice".into(),
                    expected_uid: 2000,
                    workdir: "/home/alice/fresh-workspace".into(),
                    argv: vec!["/bin/true".into()],
                    input: Vec::new(),
                    timeout: Duration::from_secs(5),
                },
                &mut cancel,
            )
            .await
            .unwrap();
    assert!(output.cancelled);
    assert!(output.status.is_none());
    assert_eq!(
        before,
        f.h.app.control.rpc().calls().len(),
        "pre-admission cancellation cannot wake any machine"
    );
}

#[tokio::test]
async fn native_creation_refuses_an_expired_attempt_before_reserving_a_machine() {
    let f = Fixture::new().await;
    let c = f.h.db.connect().await;
    c.execute("UPDATE fleet_attempts SET lease_expires_at=clock_timestamp()-interval '1 second' WHERE id=$1",&[&f.attempt.id]).await.unwrap();
    let before = f.h.app.control.rpc().calls().len();
    assert!(
        f.h.app.create(f.create_request()).await.is_err(),
        "expired fleet authority cannot create a native worker"
    );
    assert_eq!(before, f.h.app.control.rpc().calls().len());
    let count: i64 = c
        .query_one(
            "SELECT count(*) FROM machines WHERE id=$1",
            &[&f.attempt.id],
        )
        .await
        .unwrap()
        .get(0);
    assert_eq!(
        count, 0,
        "expiry must refuse before the native reservation/effect boundary"
    );
}

#[tokio::test]
async fn native_start_refuses_cancellation_while_the_environment_is_still_creating() {
    let f = Fixture::new().await;
    let machine = f.create().await;
    f.store
        .cancel(
            &Principal::User {
                id: f.user,
                instance_admin: false,
                via: hearth_control::principal::Via::Internal,
            },
            f.attempt.run,
        )
        .await
        .unwrap();
    let before = f.h.app.control.rpc().calls().len();
    assert!(
        f.h.app.start(f.user, "heartbox", machine.id).await.is_err(),
        "creation success cannot revive cancelled fleet authority"
    );
    assert_eq!(
        before,
        f.h.app.control.rpc().calls().len(),
        "cancelled worker cannot receive a host start"
    );
    let observed =
        f.h.app
            .observe(f.user, "heartbox", machine.id)
            .await
            .unwrap()
            .unwrap();
    assert_eq!(observed.state, "stopped");
}

#[tokio::test]
async fn historical_binding_allows_owned_cleanup_after_membership_revocation() {
    let f = Fixture::new().await;
    let machine = f.create().await;
    f.h.app.start(f.user, "heartbox", machine.id).await.unwrap();
    f.submit_receipt().await;
    let c = f.h.db.connect().await;
    c.execute(
        "DELETE FROM team_members WHERE user_id=$1 AND team_id=$2",
        &[&f.user, &machine.team_id],
    )
    .await
    .unwrap();
    let former_member = Principal::User {
        id: f.user,
        instance_admin: false,
        via: hearth_control::principal::Via::Internal,
    };
    let before = f.h.app.control.rpc().calls().len();
    assert!(
        f.h.app
            .control
            .stop_machine(&former_member, "heartbox", &machine.name)
            .await
            .is_err(),
        "historical cleanup ownership cannot grant ordinary machine stop access"
    );
    assert!(
        f.h.app
            .control
            .delete_machine(&former_member, "heartbox", &machine.name)
            .await
            .is_err(),
        "historical cleanup ownership cannot grant ordinary machine delete access"
    );
    assert_eq!(before, f.h.app.control.rpc().calls().len());
    let observed =
        f.h.app
            .observe(f.user, "heartbox", machine.id)
            .await
            .unwrap()
            .unwrap();
    assert_eq!(
        observed.state, "running",
        "owned cleanup must not mistake revoked access for absence"
    );
    let stopped = f.h.app.stop(f.user, "heartbox", machine.id).await.unwrap();
    assert_eq!(
        stopped.state, "stopped",
        "revocation must not leave already admitted work running"
    );
    f.store
        .observe_stopped(&f.attempt, &machine.id.to_string())
        .await
        .unwrap();
    f.store.begin_destroy(&f.attempt).await.unwrap();
    f.h.app
        .destroy(f.user, "heartbox", machine.id)
        .await
        .unwrap();
    assert!(
        f.h.app
            .observe(f.user, "heartbox", machine.id)
            .await
            .unwrap()
            .is_none()
    );
    let initiating_user = f.user.to_string();
    let attributed:i64=c.query_one("SELECT count(DISTINCT action) FROM audit_events WHERE machine_id=$1 AND actor_kind='system' AND outcome='ok' AND action IN ('machine.stop','machine.delete') AND detail->>'heartbox_attempt'=$1::text AND detail->>'initiating_user'=$2::text AND detail->>'authority'='owned-fleet-cleanup'",&[&machine.id,&initiating_user]).await.unwrap().get(0);
    assert_eq!(
        attributed, 2,
        "both trusted cleanup effects audit the system authority, initiating person and exact attempt"
    );
}

#[tokio::test]
async fn native_power_observation_does_not_trust_the_running_registry_cache() {
    let f = Fixture::new().await;
    let machine = f.create().await;
    let started = f.h.app.start(f.user, "heartbox", machine.id).await.unwrap();
    assert_eq!(started.state, "running");
    f.h.app.control.rpc().crash(&machine.host_machine_name);
    let observed =
        f.h.app
            .observe(f.user, "heartbox", machine.id)
            .await
            .unwrap()
            .unwrap();
    assert_eq!(
        observed.state, "stopped",
        "authoritative native power comes from live host inventory"
    );
    let cached: String =
        f.h.db
            .connect()
            .await
            .query_one("SELECT state FROM machines WHERE id=$1", &[&machine.id])
            .await
            .unwrap()
            .get(0);
    assert_eq!(
        cached, "running",
        "observation is independent of the persisted cached state"
    );
}

#[tokio::test]
async fn a_lost_completed_delete_reply_can_finish_without_replaying_host_deletion() {
    let f = Fixture::new().await;
    let machine = f.create().await;
    f.authorize_delete().await;
    f.h.app
        .destroy(f.user, "heartbox", machine.id)
        .await
        .unwrap();
    assert!(
        f.h.app
            .observe(f.user, "heartbox", machine.id)
            .await
            .unwrap()
            .is_none()
    );
    // Simulate losing the already-completed deletion reply: fleet SQL still
    // has its immutable destroying intent, while the native catalog is gone.
    f.h.app
        .destroy(f.user, "heartbox", machine.id)
        .await
        .unwrap();
    let deletes =
        f.h.app
            .control
            .rpc()
            .calls()
            .into_iter()
            .filter(|call| call["op"] == "delete" && call["name"] == machine.host_machine_name)
            .count();
    assert_eq!(
        deletes, 1,
        "reconciling the missing catalog must not replay host deletion"
    );
    f.store.observe_destroyed(&f.attempt).await.unwrap();
    let state: String =
        f.h.db
            .connect()
            .await
            .query_one(
                "SELECT state FROM fleet_environments WHERE attempt_id=$1",
                &[&f.attempt.id],
            )
            .await
            .unwrap()
            .get(0);
    assert_eq!(state, "destroyed");
}

#[tokio::test]
async fn a_missing_catalog_without_cleanup_authority_is_not_successful_deletion() {
    let f = Fixture::new().await;
    assert!(
        f.h.app
            .observe(f.user, "heartbox", f.attempt.id)
            .await
            .unwrap()
            .is_none()
    );
    let error =
        f.h.app
            .destroy(f.user, "heartbox", f.attempt.id)
            .await
            .unwrap_err();
    assert!(
        error.to_string().contains("durable artifact"),
        "absence cannot invent deletion authority: {error}"
    );
}

#[tokio::test]
async fn native_observation_rejects_live_disk_drift() {
    let f = Fixture::new().await;
    let machine = f.create().await;
    let disk = machine
        .disk_gib
        .expect("native create resolves the image disk size");
    f.h.app.control.rpc().reply_next(json!([{
        "name":machine.host_machine_name,"image":machine.image,
        "vcpus":machine.vcpus,"mem_mib":machine.mem_mib,"disk_gib":disk+1,
        "power":{"state":"stopped"}
    }]));
    assert!(
        f.h.app
            .observe(f.user, "heartbox", machine.id)
            .await
            .is_err(),
        "cached registry disk size cannot hide live host disk drift"
    );
    assert_eq!(
        f.h.app
            .observe(f.user, "heartbox", machine.id)
            .await
            .unwrap()
            .unwrap()
            .disk_gib,
        Some(disk),
        "the actual unchanged native host remains observable"
    );
}

#[tokio::test]
async fn ordinary_start_cannot_revive_a_cancelled_native_worker() {
    let f = Fixture::new().await;
    let machine = f.create().await;
    let who = Principal::User {
        id: f.user,
        instance_admin: false,
        via: hearth_control::principal::Via::Internal,
    };
    f.store.cancel(&who, f.attempt.run).await.unwrap();
    let before = f.h.app.control.rpc().calls().len();
    assert!(
        f.h.app
            .control
            .start_machine(&who, "heartbox", &machine.name)
            .await
            .is_err(),
        "ordinary machine start must honor native fleet cancellation"
    );
    assert_eq!(
        before,
        f.h.app.control.rpc().calls().len(),
        "cancelled native start cannot contact the host"
    );
}

#[tokio::test]
async fn ordinary_tunnel_cannot_wake_a_cancelled_native_worker() {
    let f = Fixture::new().await;
    let machine = f.create().await;
    let who = Principal::User {
        id: f.user,
        instance_admin: false,
        via: hearth_control::principal::Via::Internal,
    };
    f.store.cancel(&who, f.attempt.run).await.unwrap();
    let before = f.h.app.control.rpc().calls().len();
    let opened =
        f.h.app
            .control
            .open_tunnel(&who, "heartbox", &machine.name)
            .await;
    if let Ok(ticket) = opened {
        ticket.close().await;
        panic!("ordinary tunnel cannot wake cancelled native work");
    }
    assert_eq!(
        before,
        f.h.app.control.rpc().calls().len(),
        "cancelled native tunnel cannot contact the host"
    );
    let leases: i64 =
        f.h.db
            .connect()
            .await
            .query_one(
                "SELECT count(*) FROM machine_activity_leases WHERE machine_id=$1",
                &[&machine.id],
            )
            .await
            .unwrap()
            .get(0);
    assert_eq!(
        leases, 0,
        "native cancellation refuses before activity admission"
    );
}

#[tokio::test]
async fn uncommitted_native_create_absence_cannot_retire_the_reserved_catalog() {
    let f = Fixture::new().await;
    f.h.app
        .control
        .rpc()
        .fail_next("native create response lost");
    let error = f.h.app.create(f.create_request()).await.unwrap_err();
    assert!(error.to_string().contains("native create response lost"));
    let c = f.h.db.connect().await;
    let before = c
        .query_one(
            "SELECT name,host_machine_name,state FROM machines WHERE id=$1",
            &[&f.attempt.id],
        )
        .await
        .unwrap();
    assert_eq!(
        before.get::<_, String>(2),
        "creating",
        "failed create retains its unconfirmed native reservation"
    );
    let host_name: String = before.get(1);
    assert!(
        !f.h.app.control.rpc().host_machines().contains(&host_name),
        "the host has no committed machine record for the uncertain create"
    );
    assert!(
        f.h.app
            .control
            .reconcile_creating_machines()
            .await
            .unwrap()
            .is_empty(),
        "native Heartbox reservations remain governed by their own lifecycle"
    );
    f.h.app.control.rpc().set_partial_resource(&host_name, true);
    f.authorize_delete().await;
    let destroyed = f.h.app.destroy(f.user, "heartbox", f.attempt.id).await;
    assert!(
        destroyed.is_err(),
        "empty native machine inventory cannot prove an uncommitted create's resource absent"
    );
    let retained = c
        .query_opt(
            "SELECT name,host_machine_name,state FROM machines WHERE id=$1",
            &[&f.attempt.id],
        )
        .await
        .unwrap()
        .expect("uncertain create must retain its exact catalog identity for reconciliation");
    assert_eq!(retained.get::<_, String>(0), before.get::<_, String>(0));
    assert_eq!(retained.get::<_, String>(1), host_name);
    assert_eq!(retained.get::<_, String>(2), "creating");
}

#[tokio::test]
async fn a_clean_failed_native_create_can_retire_after_resource_absence_is_proven() {
    let f = Fixture::new().await;
    f.h.app
        .control
        .rpc()
        .fail_next("native create response lost");
    assert!(f.h.app.create(f.create_request()).await.is_err());
    let c = f.h.db.connect().await;
    let row = c
        .query_one(
            "SELECT host_machine_name,state FROM machines WHERE id=$1",
            &[&f.attempt.id],
        )
        .await
        .unwrap();
    let host_name: String = row.get(0);
    assert_eq!(row.get::<_, String>(1), "creating");
    assert!(!f.h.app.control.rpc().host_machines().contains(&host_name));
    f.h.app
        .control
        .rpc()
        .set_partial_resource(&host_name, false);
    f.authorize_delete().await;
    f.h.app
        .destroy(f.user, "heartbox", f.attempt.id)
        .await
        .expect("a failed create with proven native resource absence can finish cleanup");
    let retained: i64 = c
        .query_one(
            "SELECT count(*) FROM machines WHERE id=$1",
            &[&f.attempt.id],
        )
        .await
        .unwrap()
        .get(0);
    assert_eq!(
        retained, 0,
        "clean failed creation must not remain reserved forever"
    );
    assert!(
        f.h.app
            .observe(f.user, "heartbox", f.attempt.id)
            .await
            .unwrap()
            .is_none()
    );
}

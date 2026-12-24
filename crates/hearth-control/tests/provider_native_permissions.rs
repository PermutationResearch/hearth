#![cfg(feature = "synthetic-provider")]
use crate::common;
#[path = "provider_native/common.rs"]
mod fixture;
use fixture::*;
use hearth_acp_client::PermissionId;
use hearth_control::threads::{NativePermissionOption, NativePermissionRequest};
use serde_json::json;

async fn fixture() -> Fixture {
    fixture_for(
        hearth_provider_registry::ProviderRegistry::synthetic_fixture(),
        hearth_provider_registry::ProviderId::Synthetic,
    )
    .await
}

fn control(f: &Fixture) -> hearth_control::service::Control<common::FakeRpc> {
    hearth_control::service::Control::new(f.db.pool.clone(), common::FakeRpc::new())
}
fn who(f: &Fixture) -> hearth_control::principal::Principal {
    hearth_control::principal::Principal::User {
        id: f.person,
        instance_admin: false,
        via: hearth_control::principal::Via::Internal,
    }
}

fn request() -> NativePermissionRequest {
    NativePermissionRequest {
        request_id: PermissionId::String("vendor-request-1".into()),
        call_id: "native-tool-1".into(),
        title: "Write controlled file".into(),
        tool_kind: "execute".into(),
        tool_input: json!({"command":"printf test"}),
        options: vec![
            NativePermissionOption {
                option_id: "allow".into(),
                name: "Allow once".into(),
                kind: "allow_once".into(),
            },
            NativePermissionOption {
                option_id: "deny".into(),
                name: "Deny once".into(),
                kind: "reject_once".into(),
            },
        ],
        deadline_unix: unix() + 30,
    }
}
#[tokio::test]
async fn exact_native_request_replay_has_one_identity_and_conflicts_cannot_change_scope() {
    let f = fixture().await;
    let lease = f.store.begin(f.thread).await.unwrap();
    assert_eq!(
        (
            lease.scope().person,
            lease.scope().machine,
            lease.scope().team
        ),
        (f.person, f.machine, f.team)
    );
    let requested = request();
    let id = f
        .store
        .request_permission(&lease, requested.clone())
        .await
        .expect("a native request must be durable before requesting a human decision");
    assert_eq!(
        f.store
            .request_permission(&lease, requested.clone())
            .await
            .unwrap(),
        id
    );
    let mut changed = requested;
    changed.tool_input = json!({"command":"different"});
    assert!(f.store.request_permission(&lease, changed).await.is_err());
    let c = f.db.connect().await;
    let count:i64=c.query_one("SELECT count(*) FROM thread_events WHERE thread_id=$1 AND kind='provider.permission.requested'",&[&f.thread]).await.unwrap().get(0);
    assert_eq!(
        count, 1,
        "exact replay must neither duplicate approval nor its journal event"
    );
}
#[tokio::test]
async fn only_starter_decides_once_and_delivery_intent_cannot_be_replayed() {
    let f = fixture().await;
    let lease = f.store.begin(f.thread).await.unwrap();
    let id = f.store.request_permission(&lease, request()).await.unwrap();
    assert!(
        f.store
            .decide_permission(
                &control(&f),
                &hearth_control::principal::Principal::System,
                f.thread,
                id,
                true
            )
            .await
            .is_err()
    );
    f.store
        .decide_permission(&control(&f), &who(&f), f.thread, id, true)
        .await
        .unwrap();
    assert!(
        f.store
            .decide_permission(&control(&f), &who(&f), f.thread, id, false)
            .await
            .is_err()
    );
    let reply = f
        .store
        .intend_permission_delivery(&lease, id)
        .await
        .unwrap();
    assert_eq!(reply.option_id, "allow");
    assert!(
        f.store
            .intend_permission_delivery(&lease, id)
            .await
            .is_err(),
        "an allow whose delivery may have happened must never be replayed"
    );
    let c = f.db.connect().await;
    let state: String = c
        .query_one("SELECT state FROM threads WHERE id=$1", &[&f.thread])
        .await
        .unwrap()
        .get(0);
    assert_eq!(
        state, "running",
        "waiting for native approval must preserve the live generation"
    );
    let executors: i64 = c
        .query_one(
            "SELECT count(*) FROM thread_tool_calls WHERE thread_id=$1",
            &[&f.thread],
        )
        .await
        .unwrap()
        .get(0);
    assert_eq!(
        executors, 0,
        "native callbacks must never enter Hearth's executor"
    );
}
#[tokio::test]
async fn interrupted_native_approval_cannot_deliver_a_late_allow() {
    let f = fixture().await;
    let lease = f.store.begin(f.thread).await.unwrap();
    let id = f.store.request_permission(&lease, request()).await.unwrap();
    f.store
        .decide_permission(&control(&f), &who(&f), f.thread, id, true)
        .await
        .unwrap();
    f.store
        .interrupt(&lease, "controlled transport loss")
        .await
        .unwrap();
    assert!(
        f.store
            .intend_permission_delivery(&lease, id)
            .await
            .is_err()
    );
    assert!(
        f.store
            .decide_permission(&control(&f), &who(&f), f.thread, id, true)
            .await
            .is_err()
    );
}
#[tokio::test]
async fn native_deadline_and_session_expiry_never_create_permission_authority() {
    let f = fixture().await;
    let lease = f.store.begin(f.thread).await.unwrap();
    let mut expired = request();
    expired.deadline_unix = unix() - 1;
    assert!(f.store.request_permission(&lease, expired).await.is_err());
    let id = f.store.request_permission(&lease, request()).await.unwrap();
    f.db.connect().await.execute("UPDATE provider_runtime_sessions SET expires_at=clock_timestamp()-interval '1 second' WHERE id=$1",&[&lease.scope().session]).await.unwrap();
    assert!(
        f.store
            .decide_permission(&control(&f), &who(&f), f.thread, id, true)
            .await
            .is_err()
    );
    assert!(
        f.store
            .intend_permission_delivery(&lease, id)
            .await
            .is_err()
    );
}

#[tokio::test]
async fn durable_cancellation_fences_a_decided_allow_before_delivery() {
    let f = fixture().await;
    let lease = f.store.begin(f.thread).await.unwrap();
    let id = f.store.request_permission(&lease, request()).await.unwrap();
    f.store
        .decide_permission(&control(&f), &who(&f), f.thread, id, true)
        .await
        .unwrap();
    let c = f.db.connect().await;
    c.execute(
        "UPDATE machine_event_counters SET seq=seq+1 WHERE machine_id=$1",
        &[&f.machine],
    )
    .await
    .unwrap();
    c.execute("INSERT INTO thread_events(thread_id,seq,machine_id,machine_seq,actor_kind,kind,payload) SELECT $1,(SELECT max(seq)+1 FROM thread_events WHERE thread_id=$1),$2,seq,'system','turn.cancel_requested','{}' FROM machine_event_counters WHERE machine_id=$2",&[&f.thread,&f.machine]).await.unwrap();
    assert!(
        f.store
            .intend_permission_delivery(&lease, id)
            .await
            .is_err(),
        "durable cancellation must win before an allow reply is made available"
    );
}

#[tokio::test]
async fn polling_distinguishes_live_waiting_from_one_shot_delivery_and_terminal_errors() {
    let f = fixture().await;
    let lease = f.store.begin(f.thread).await.unwrap();
    let id = f.store.request_permission(&lease, request()).await.unwrap();
    assert!(
        f.store
            .permission_reply_if_decided(&lease, id)
            .await
            .expect("a live undecided request must be distinguishable from a terminal error")
            .is_none()
    );
    f.store
        .decide_permission(&control(&f), &who(&f), f.thread, id, true)
        .await
        .unwrap();
    let reply = f
        .store
        .permission_reply_if_decided(&lease, id)
        .await
        .unwrap()
        .expect("a decided request must durably claim its one-shot reply");
    assert_eq!(reply.request_id, request().request_id);
    assert_eq!(reply.option_id, "allow");
    let intended: i64 = f.db.connect().await.query_one(
        "SELECT count(*) FROM provider_native_permission_delivery_intents WHERE permission_id=$1",
        &[&id],
    ).await.unwrap().get(0);
    assert_eq!(intended, 1, "Some must follow the durable delivery intent");
    assert!(
        f.store
            .permission_reply_if_decided(&lease, id)
            .await
            .is_err(),
        "an intended reply is terminal rather than another pending poll"
    );
    let mut next = request();
    next.request_id = PermissionId::String("vendor-request-pending-stop".into());
    let pending = f.store.request_permission(&lease, next).await.unwrap();
    f.store
        .interrupt(&lease, "transport disappeared")
        .await
        .unwrap();
    assert!(
        f.store
            .permission_reply_if_decided(&lease, pending)
            .await
            .is_err(),
        "an invalidated undecided request must never look merely pending"
    );
}

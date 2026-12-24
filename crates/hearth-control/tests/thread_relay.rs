//! Two control-plane instances on one database (migration 29): a viewer
//! attached to one instance sees the run another instance executes, and an
//! instance shutting down hands its running threads to the others.
use crate::common;

use std::time::Duration;

use common::agent::world;
use hearth_control::models::Models;
use hearth_control::principal::Principal;
use hearth_control::threads::{Live, Threads, bus};
use hearth_testmodel::Reply;
use serde_json::json;
use uuid::Uuid;

async fn alice(w: &common::agent::World) -> Principal {
    let id: Uuid =
        w.h.db
            .connect()
            .await
            .query_one("SELECT id FROM users WHERE oidc_subject = 'alice'", &[])
            .await
            .unwrap()
            .get(0);
    Principal::User {
        id,
        instance_admin: false,
        via: hearth_control::principal::Via::Internal,
    }
}

/// Another instance: its own viewers and runs, the same database.
fn other_instance(w: &common::agent::World) -> Threads {
    Threads::new(
        w.h.db.pool.clone(),
        Models::from_config(&[], None, None).unwrap(),
        w.lease,
    )
}

#[tokio::test]
async fn a_viewer_on_another_instance_sees_the_run_live() {
    let w = world(
        vec![Reply::text("first"), Reply::text("second")],
        Duration::from_secs(30),
    )
    .await;
    let id = w.start("one", json!({})).await;
    w.settled(&id).await;
    let thread: Uuid = id.parse().unwrap();

    let b = other_instance(&w);
    let mut relay = bus::spawn(b.clone(), w.h.db.url.clone());
    relay.ready().await;
    let (stored, mut live) = b
        .subscribe(&w.h.app.control, &alice(&w).await, thread, 0)
        .await
        .unwrap();
    let head = stored.last().unwrap().seq;

    // Instance A (the harness) runs the next turn.
    let (status, _) = w
        .call(
            &w.alice,
            "POST",
            &format!("/api/v1/threads/{id}/messages"),
            Some(json!({"text": "two"})),
        )
        .await;
    assert!(status.is_success(), "{status}");
    w.settled(&id).await;

    let mut seen = Vec::new();
    let finished = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            match live.recv().await.unwrap() {
                Live::Event(e) => {
                    assert!(e.seq > head, "replayed history twice: {}", e.seq);
                    assert!(!seen.contains(&e.seq), "delivered {} twice", e.seq);
                    seen.push(e.seq);
                    let last: i64 =
                        w.h.db
                            .connect()
                            .await
                            .query_one(
                                "SELECT max(seq) FROM thread_events WHERE thread_id = $1",
                                &[&thread],
                            )
                            .await
                            .unwrap()
                            .get(0);
                    if e.seq == last {
                        return;
                    }
                }
                Live::Delta { .. } => panic!("deltas stay on the running instance"),
            }
        }
    })
    .await;
    assert!(
        finished.is_ok(),
        "the other instance's viewer got only {seen:?}"
    );
    let mut sorted = seen.clone();
    sorted.sort();
    assert_eq!(seen, sorted, "in order");
    relay.stop().await;
}

#[tokio::test]
async fn shutdown_releases_only_this_instances_running_threads() {
    let w = world(
        vec![Reply::text("first"), Reply::text("second")],
        Duration::from_secs(30),
    )
    .await;
    let a = w.start("one", json!({})).await;
    w.settled(&a).await;
    let b = w.start("two", json!({})).await;
    w.settled(&b).await;
    let mine = w.h.app.threads.instance().to_string();
    let client = w.h.db.connect().await;
    // As if each were mid-run: one leased here, one by another instance.
    for (id, owner) in [
        (&a, format!("{mine}:run")),
        (&b, "control-elsewhere:run".to_string()),
    ] {
        client
            .execute(
                "UPDATE threads SET state = 'running', lease_owner = $2,
                        lease_expires_at = clock_timestamp() + interval '1 hour'
                  WHERE id = $1::text::uuid",
                &[id, &owner],
            )
            .await
            .unwrap();
    }
    assert_eq!(w.h.app.threads.release_leases().await.unwrap(), 1);
    let expired = |id: &String| {
        let client = &client;
        let id = id.clone();
        async move {
            client
                .query_one(
                    "SELECT lease_expires_at <= clock_timestamp() FROM threads WHERE id = $1::text::uuid",
                    &[&id],
                )
                .await
                .unwrap()
                .get::<_, bool>(0)
        }
    };
    assert!(expired(&a).await, "ours is handed over");
    assert!(!expired(&b).await, "another instance's run is untouched");
}

/// A database that answers slowly for a moment (here: the thread row held
/// by someone else for longer than one renewal attempt, well inside the
/// lease) must not cancel the run.
#[tokio::test]
async fn a_slow_database_moment_does_not_cancel_a_running_turn() {
    let w = world(
        vec![
            Reply::text("one two three four five six seven eight nine ten eleven twelve").slow(400),
        ],
        Duration::from_secs(6),
    )
    .await;
    let id = w.start("go", json!({})).await;
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while w.thread(&id).await["state"] != "running" {
        assert!(std::time::Instant::now() < deadline, "never started");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let mut holder = w.h.db.connect().await;
    let held = holder.transaction().await.unwrap();
    held.execute(
        "SELECT 1 FROM threads WHERE id = $1::text::uuid FOR UPDATE",
        &[&id],
    )
    .await
    .unwrap();
    tokio::time::sleep(Duration::from_millis(2_500)).await;
    held.commit().await.unwrap();
    let thread = w.settled(&id).await;
    let kinds = w.kinds(&id).await;
    assert!(
        !kinds.iter().any(|k| k.starts_with("turn.cancel")),
        "the run was cancelled: {kinds:?} ({thread})"
    );
    assert!(kinds.iter().any(|k| k == "assistant.message"), "{kinds:?}");
}

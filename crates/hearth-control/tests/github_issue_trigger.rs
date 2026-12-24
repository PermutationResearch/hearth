//! GitHub issue deliveries are authenticated, deduplicated, and queued as a person.
use crate::common;

use axum::http::StatusCode;
use common::agent::world;
use common::harness::Harness;
use hearth_control::github_issue_trigger::{Settings, Trigger};
use hearth_control::models::Models;
use hearth_control::threads::Threads;
use hearth_testmodel::Reply;
use serde_json::{Value, json};
use std::time::Duration;
use uuid::Uuid;

fn sign(secret: &[u8], body: &Value) -> String {
    let key = ring::hmac::Key::new(ring::hmac::HMAC_SHA256, secret);
    format!(
        "sha256={}",
        ring::hmac::sign(&key, body.to_string().as_bytes())
            .as_ref()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>()
    )
}

#[tokio::test]
async fn signed_issue_queues_once_and_existing_dispatcher_starts_triage() {
    let w = world(vec![Reply::text("Issue triaged.")], Duration::from_secs(30)).await;
    let (status, mate) = w
        .call(
            &w.alice,
            "POST",
            "/api/v1/teams/acme/teammates",
            Some(json!({"handle":"triage", "machine":"dev", "brief":"Triage issues."})),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{mate}");
    let db = w.h.db.connect().await;
    let alice: Uuid = db
        .query_one(
            "SELECT id FROM users WHERE email = $1",
            &[&"alice@example.test"],
        )
        .await
        .unwrap()
        .get(0);
    let secret = b"a test secret long enough";
    let secret_dir = common::TempDir::new();
    let secret_file = secret_dir.0.join("github-secret");
    std::fs::write(&secret_file, secret).unwrap();
    let settings = Settings {
        repository_id: 17,
        label: "hearth-triage".into(),
        team: "acme".into(),
        teammate: "triage".into(),
        runs_as: alice,
        secret_file,
    };
    let h = Harness::attach(&w.h.db.url, |pool| {
        Threads::new(pool, Models::default(), Duration::from_secs(30))
            .with_github_issue_trigger(Trigger::load(settings).unwrap())
    })
    .await;
    let payload = json!({"action":"labeled","repository":{"id":17,"full_name":"PermutationResearch/hearth"},"issue":{"number":42},"label":{"name":"hearth-triage"}});
    let sig = sign(secret, &payload);
    let delivery = Uuid::new_v4().to_string();
    let headers = [
        ("x-github-event", "issues"),
        ("x-github-delivery", delivery.as_str()),
        ("x-hub-signature-256", sig.as_str()),
    ];
    let bad = [
        ("x-github-event", "issues"),
        ("x-github-delivery", delivery.as_str()),
        ("x-hub-signature-256", "sha256=bad"),
    ];
    assert_eq!(
        h.send("POST", "/hooks/github/issues", &bad, Some(payload.clone()))
            .await
            .0,
        StatusCode::FORBIDDEN
    );
    let mut ignored = payload.clone();
    ignored["label"]["name"] = json!("other-label");
    let ignored_sig = sign(secret, &ignored);
    let ignored_delivery = Uuid::new_v4().to_string();
    let ignored_headers = [
        ("x-github-event", "issues"),
        ("x-github-delivery", ignored_delivery.as_str()),
        ("x-hub-signature-256", ignored_sig.as_str()),
    ];
    assert_eq!(
        h.send(
            "POST",
            "/hooks/github/issues",
            &ignored_headers,
            Some(ignored)
        )
        .await
        .0,
        StatusCode::ACCEPTED
    );
    let row = db
        .query_one("SELECT count(*) FROM teammate_asks", &[])
        .await
        .unwrap();
    assert_eq!(row.get::<_, i64>(0), 0);
    let (a, b) = tokio::join!(
        h.send(
            "POST",
            "/hooks/github/issues",
            &headers,
            Some(payload.clone())
        ),
        h.send(
            "POST",
            "/hooks/github/issues",
            &headers,
            Some(payload.clone())
        )
    );
    assert_eq!((a.0, b.0), (StatusCode::ACCEPTED, StatusCode::ACCEPTED));
    let row = db.query_one("SELECT (SELECT count(*) FROM github_issue_deliveries), (SELECT count(*) FROM teammate_asks)", &[]).await.unwrap();
    assert_eq!((row.get::<_, i64>(0), row.get::<_, i64>(1)), (1, 1));
    let row = db
        .query_one("SELECT message, via, state FROM teammate_asks", &[])
        .await
        .unwrap();
    assert!(
        row.get::<_, String>(0)
            .contains("https://github.com/PermutationResearch/hearth/issues/42")
    );
    assert_eq!(row.get::<_, String>(1), "github");
    assert_eq!(row.get::<_, String>(2), "queued");
    // A fresh receiver on the same durable database must also deduplicate.
    drop(h);
    let restarted_settings = Settings {
        repository_id: 17,
        label: "hearth-triage".into(),
        team: "acme".into(),
        teammate: "triage".into(),
        runs_as: alice,
        secret_file: secret_dir.0.join("github-secret"),
    };
    let h = Harness::attach(&w.h.db.url, |pool| {
        Threads::new(pool, Models::default(), Duration::from_secs(30))
            .with_github_issue_trigger(Trigger::load(restarted_settings).unwrap())
    })
    .await;
    assert_eq!(
        h.send(
            "POST",
            "/hooks/github/issues",
            &headers,
            Some(payload.clone())
        )
        .await
        .0,
        StatusCode::ACCEPTED
    );
    assert_eq!(
        db.query_one("SELECT count(*) FROM teammate_asks", &[])
            .await
            .unwrap()
            .get::<_, i64>(0),
        1
    );
    let bob: Uuid = db
        .query_one(
            "SELECT id FROM users WHERE email = $1",
            &[&"bob@example.test"],
        )
        .await
        .unwrap()
        .get(0);
    let viewer_settings = Settings {
        repository_id: 17,
        label: "hearth-triage".into(),
        team: "acme".into(),
        teammate: "triage".into(),
        runs_as: bob,
        secret_file: secret_dir.0.join("github-secret"),
    };
    let viewer = Harness::attach(&w.h.db.url, |pool| {
        Threads::new(pool, Models::default(), Duration::from_secs(30))
            .with_github_issue_trigger(Trigger::load(viewer_settings).unwrap())
    })
    .await;
    let viewer_delivery = Uuid::new_v4().to_string();
    let viewer_headers = [
        ("x-github-event", "issues"),
        ("x-github-delivery", viewer_delivery.as_str()),
        ("x-hub-signature-256", sig.as_str()),
    ];
    assert_eq!(
        viewer
            .send(
                "POST",
                "/hooks/github/issues",
                &viewer_headers,
                Some(payload.clone())
            )
            .await
            .0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        db.query_one("SELECT count(*) FROM teammate_asks", &[])
            .await
            .unwrap()
            .get::<_, i64>(0),
        1,
        "a viewer must not enqueue an ask"
    );
    assert_eq!(
        w.h.app
            .threads
            .dispatch_teammates(&w.h.app.control)
            .await
            .unwrap(),
        1
    );
    w.h.app.threads.idle_for_tests().await;
    let mode: String = db.query_one("SELECT mode FROM threads WHERE teammate_ask_id = (SELECT id FROM teammate_asks LIMIT 1)", &[]).await.unwrap().get(0);
    assert_eq!(
        mode, "ask",
        "GitHub triage must require approval for changes"
    );
    let row = db.query_one("SELECT state, (SELECT count(*) FROM threads WHERE teammate_ask_id = teammate_asks.id) FROM teammate_asks", &[]).await.unwrap();
    assert_eq!(
        (row.get::<_, String>(0), row.get::<_, i64>(1)),
        ("started".into(), 1)
    );
    let later_delivery = Uuid::new_v4().to_string();
    let later_headers = [
        ("x-github-event", "issues"),
        ("x-github-delivery", later_delivery.as_str()),
        ("x-hub-signature-256", sig.as_str()),
    ];
    assert_eq!(
        h.send(
            "POST",
            "/hooks/github/issues",
            &later_headers,
            Some(payload.clone())
        )
        .await
        .0,
        StatusCode::ACCEPTED
    );
    db.execute("UPDATE teammate_asks SET state='starting', started_at=clock_timestamp()-interval '10 minutes' WHERE state='queued' AND via='github'", &[]).await.unwrap();
    assert_eq!(
        w.h.app
            .threads
            .dispatch_teammates(&w.h.app.control)
            .await
            .unwrap(),
        0
    );
    assert_eq!(
        h.send(
            "POST",
            "/hooks/github/issues",
            &later_headers,
            Some(payload)
        )
        .await
        .0,
        StatusCode::ACCEPTED
    );
    let row = db.query_one("SELECT state, (SELECT count(*) FROM threads WHERE teammate_ask_id=teammate_asks.id) FROM teammate_asks WHERE state='uncertain'", &[]).await.unwrap();
    assert_eq!(
        (row.get::<_, String>(0), row.get::<_, i64>(1)),
        ("uncertain".into(), 0)
    );
}

#[tokio::test]
async fn upgrade_keeps_existing_asks_and_accepts_github_provenance() {
    let before = hearth_control::db::MIGRATIONS
        .iter()
        .position(|m| m.version == 84)
        .unwrap();
    let database = common::TestDb::with_migrations(&hearth_control::db::MIGRATIONS[..before]).await;
    let mut db = database.connect().await;
    let (user, team, machine, mate) = (
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
    );
    db.execute(
        "INSERT INTO users(id, oidc_issuer, oidc_subject) VALUES ($1, 'test', 'github-upgrade')",
        &[&user],
    )
    .await
    .unwrap();
    db.execute(
        "INSERT INTO teams(id, slug, name) VALUES ($1, 'github-upgrade', 'GitHub upgrade')",
        &[&team],
    )
    .await
    .unwrap();
    db.execute("INSERT INTO teammates(id, team_id, handle, name, machine_id, brief, mode, workdir, token_budget, created_by) VALUES ($1, $2, 'mate', 'Mate', $3, 'brief', 'ask', '~', 100, $4)", &[&mate,&team,&machine,&user]).await.unwrap();
    db.execute("INSERT INTO teammate_asks(teammate_id,asked_by,message,via) VALUES ($1,$2,'existing ask','person')", &[&mate,&user]).await.unwrap();
    hearth_control::db::migrate_with(&mut db, hearth_control::db::MIGRATIONS)
        .await
        .unwrap();
    let rows = db
        .query("SELECT message,via FROM teammate_asks ORDER BY id", &[])
        .await
        .unwrap();
    assert_eq!(
        (
            rows.len(),
            rows[0].get::<_, String>(0),
            rows[0].get::<_, String>(1)
        ),
        (1, "existing ask".into(), "person".into())
    );
    let row = db.query_one("INSERT INTO teammate_asks(teammate_id,asked_by,message,via) VALUES ($1,$2,'issue','github') RETURNING id", &[&mate,&user]).await.unwrap();
    let ask: i64 = row.get(0);
    let delivery = Uuid::new_v4();
    db.execute("INSERT INTO github_issue_deliveries(delivery_id,repository_id,issue_number,teammate_ask_id) VALUES ($1,17,42,$2)", &[&delivery,&ask]).await.unwrap();
    assert!(
        db.execute(
            "DELETE FROM github_issue_deliveries WHERE delivery_id=$1",
            &[&delivery]
        )
        .await
        .is_err()
    );
}

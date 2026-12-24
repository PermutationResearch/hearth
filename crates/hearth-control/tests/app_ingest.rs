//! App ingest authorizes the grant and appends to the thread journal.
use crate::common;

use axum::http::StatusCode;
use common::harness::Harness;
use serde_json::{Value, json};
use uuid::Uuid;

struct Fixture {
    h: Harness,
    login: String,
    thread: Uuid,
}

impl Fixture {
    async fn new() -> Self {
        let h = Harness::new().await;
        let login = h.login("root-admin").await;
        let (status, body, _) = h
            .call(
                "POST",
                "/api/v1/teams",
                Some(&login),
                Some(json!({"slug":"acme","name":"Acme"})),
            )
            .await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        let (status, body, _) = h
            .call(
                "POST",
                "/api/v1/teams/acme/machines",
                Some(&login),
                Some(json!({"name":"dev","image":"ubuntu"})),
            )
            .await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        let c = h.db.connect().await;
        let team: Uuid = c
            .query_one("SELECT id FROM teams WHERE slug='acme'", &[])
            .await
            .unwrap()
            .get(0);
        let machine: Uuid = c
            .query_one(
                "SELECT id FROM machines WHERE team_id=$1 AND name='dev'",
                &[&team],
            )
            .await
            .unwrap()
            .get(0);
        let user: Uuid = c
            .query_one(
                "SELECT user_id FROM team_members WHERE team_id=$1 AND role='owner'",
                &[&team],
            )
            .await
            .unwrap()
            .get(0);
        let thread = Uuid::new_v4();
        c.execute("INSERT INTO threads(id,team_id,machine_id,started_by,title,model,profile_digest,workdir) VALUES($1,$2,$3,$4,'ingest fixture','fixture','fixture','/home/test')", &[&thread,&team,&machine,&user]).await.unwrap();
        drop(c);
        Self { h, login, thread }
    }
    async fn app(&self, name: &str) -> (Uuid, String) {
        let (status, body, _) = self
            .h
            .call(
                "POST",
                "/api/v1/teams/acme/apps",
                Some(&self.login),
                Some(json!({"name":name,"thread_id":self.thread})),
            )
            .await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        (
            body["id"].as_str().unwrap().parse().unwrap(),
            body["token"].as_str().unwrap().to_owned(),
        )
    }
    async fn ingest(&self, id: Uuid, token: &str) -> (StatusCode, Value) {
        let (status, body, _) = self
            .h
            .call(
                "POST",
                &format!("/api/v1/apps/{id}/ingest"),
                Some(token),
                Some(json!({"event":"coffee", "details":{"steps":[{"action":"stir"},1]}})),
            )
            .await;
        (status, body)
    }
}

#[tokio::test]
async fn app_ingest_is_app_scoped_and_written_in_the_hash_chain() {
    let f = Fixture::new().await;
    let (one, token) = f.app("one").await;
    let (two, _) = f.app("two").await;
    assert_eq!(f.ingest(two, &token).await.0, StatusCode::FORBIDDEN);
    let (status, body) = f.ingest(one, &token).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let c = f.h.db.connect().await;
    let row = c
        .query_one(
            "SELECT actor_kind,payload FROM thread_events WHERE thread_id=$1 AND kind='app.ingest'",
            &[&f.thread],
        )
        .await
        .unwrap();
    assert_eq!(row.get::<_, String>(0), "system");
    let payload: Value = row.get(1);
    assert_eq!(payload["app_id"], json!(one));
    fn decode(value: &Value) -> Value {
        match value {
            Value::Object(object) => {
                let fields = object["fields"].as_array().unwrap();
                Value::Object(
                    fields
                        .iter()
                        .map(|entry| {
                            let pair = entry.as_array().unwrap();
                            (pair[0].as_str().unwrap().to_owned(), decode(&pair[1]))
                        })
                        .collect(),
                )
            }
            Value::Array(items) => Value::Array(items.iter().map(decode).collect()),
            scalar => scalar.clone(),
        }
    }
    assert_eq!(
        decode(&payload["body"]),
        json!({"event":"coffee", "details":{"steps":[{"action":"stir"},1]}})
    );
    assert!(!payload.to_string().contains(&token));
    let report = hearth_control::integrity::verify(&c, None).await.unwrap();
    assert!(report.ok(), "{:?}", report.problems);
    drop(c);
    f.h.db.drop_db().await;
}

#[tokio::test]
async fn revoked_and_expired_grants_cannot_append() {
    let f = Fixture::new().await;
    let (revoked, token) = f.app("revoked").await;
    let (status, body, _) =
        f.h.call(
            "POST",
            &format!("/api/v1/apps/{revoked}/revoke"),
            Some(&f.login),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
    assert_eq!(f.ingest(revoked, &token).await.0, StatusCode::FORBIDDEN);
    let (expired, expired_token) = f.app("expired").await;
    let c = f.h.db.connect().await;
    c.execute("UPDATE app_ingest_grants SET expires_at=clock_timestamp()-interval '1 second' WHERE app_id=$1", &[&expired]).await.unwrap();
    drop(c);
    assert_eq!(
        f.ingest(expired, &expired_token).await.0,
        StatusCode::FORBIDDEN
    );
    let c = f.h.db.connect().await;
    let count: i64 = c
        .query_one(
            "SELECT count(*) FROM thread_events WHERE thread_id=$1 AND kind='app.ingest'",
            &[&f.thread],
        )
        .await
        .unwrap()
        .get(0);
    assert_eq!(count, 0);
    drop(c);
    f.h.db.drop_db().await;
}

#[tokio::test]
async fn app_creation_requires_owner_and_thread_access() {
    let f = Fixture::new().await;
    let member = f.h.login("bob").await;
    let (status, body, _) =
        f.h.call(
            "POST",
            "/api/v1/teams/acme/members",
            Some(&f.login),
            Some(json!({"email":"bob@example.test","role":"member"})),
        )
        .await;
    assert!(status.is_success(), "{body}");
    let (status, _, _) =
        f.h.call(
            "POST",
            "/api/v1/teams/acme/apps",
            Some(&member),
            Some(json!({"name":"denied","thread_id":f.thread})),
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let c = f.h.db.connect().await;
    let count: i64 = c
        .query_one("SELECT count(*) FROM apps", &[])
        .await
        .unwrap()
        .get(0);
    assert_eq!(count, 0);
    drop(c);
    f.h.db.drop_db().await;
}

#[tokio::test]
async fn rejected_payload_does_not_append() {
    let f = Fixture::new().await;
    let (id, token) = f.app("large").await;
    let (status, _, _) =
        f.h.call(
            "POST",
            &format!("/api/v1/apps/{id}/ingest"),
            Some(&token),
            Some(json!({"data":"x".repeat(32768)})),
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _, _) =
        f.h.call(
            "POST",
            &format!("/api/v1/apps/{id}/ingest"),
            Some(&token),
            Some(json!({"accidental_token":token})),
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let c = f.h.db.connect().await;
    let count: i64 = c
        .query_one(
            "SELECT count(*) FROM thread_events WHERE thread_id=$1 AND kind='app.ingest'",
            &[&f.thread],
        )
        .await
        .unwrap()
        .get(0);
    assert_eq!(count, 0);
    drop(c);
    f.h.db.drop_db().await;
}

#[tokio::test]
async fn thread_from_another_team_cannot_be_bound() {
    let f = Fixture::new().await;
    let (status, body, _) =
        f.h.call(
            "POST",
            "/api/v1/teams",
            Some(&f.login),
            Some(json!({"slug":"other","name":"Other"})),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let (status, _, _) =
        f.h.call(
            "POST",
            "/api/v1/teams/other/apps",
            Some(&f.login),
            Some(json!({"name":"wrong-team","thread_id":f.thread})),
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let c = f.h.db.connect().await;
    let count: i64 = c
        .query_one("SELECT count(*) FROM apps", &[])
        .await
        .unwrap()
        .get(0);
    assert_eq!(count, 0);
    drop(c);
    f.h.db.drop_db().await;
}

#[tokio::test]
async fn journal_failure_rejects_the_ingest() {
    let f = Fixture::new().await;
    let (id, token) = f.app("failure").await;
    let c = f.h.db.connect().await;
    c.batch_execute("CREATE FUNCTION refuse_app_ingest() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN IF NEW.kind = 'app.ingest' THEN RAISE EXCEPTION 'test append failure'; END IF; RETURN NEW; END $$; CREATE TRIGGER refuse_app_ingest BEFORE INSERT ON thread_events FOR EACH ROW EXECUTE FUNCTION refuse_app_ingest();").await.unwrap();
    let (status, _) = f.ingest(id, &token).await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    let count: i64 = c
        .query_one(
            "SELECT count(*) FROM thread_events WHERE thread_id=$1 AND kind='app.ingest'",
            &[&f.thread],
        )
        .await
        .unwrap()
        .get(0);
    assert_eq!(count, 0);
    drop(c);
    f.h.db.drop_db().await;
}

#[tokio::test]
async fn viewer_cannot_mint_a_thread_write_grant() {
    let f = Fixture::new().await;
    let c = f.h.db.connect().await;
    c.execute("UPDATE machine_grants SET role='viewer' WHERE machine_id=(SELECT machine_id FROM threads WHERE id=$1)", &[&f.thread]).await.unwrap();
    let (status, _, _) =
        f.h.call(
            "POST",
            "/api/v1/teams/acme/apps",
            Some(&f.login),
            Some(json!({"name":"viewer","thread_id":f.thread})),
        )
        .await;
    assert_eq!(
        status,
        StatusCode::FORBIDDEN,
        "viewers must not mint write grants"
    );
    drop(c);
    f.h.db.drop_db().await;
}

#[tokio::test]
async fn grant_stops_when_owner_loses_machine_access_and_owner_can_revoke() {
    let f = Fixture::new().await;
    let (id, token) = f.app("access-loss").await;
    let c = f.h.db.connect().await;
    c.execute(
        "DELETE FROM machine_grants WHERE machine_id=(SELECT machine_id FROM threads WHERE id=$1)",
        &[&f.thread],
    )
    .await
    .unwrap();
    assert_eq!(
        f.ingest(id, &token).await.0,
        StatusCode::FORBIDDEN,
        "removed machine access must end write authority"
    );
    let (status, _, _) =
        f.h.call(
            "POST",
            &format!("/api/v1/apps/{id}/revoke"),
            Some(&f.login),
            None,
        )
        .await;
    assert_eq!(
        status,
        StatusCode::NO_CONTENT,
        "a team owner must be able to revoke after access loss"
    );
    drop(c);
    f.h.db.drop_db().await;
}

#[tokio::test]
async fn grant_stops_when_owner_loses_team_ownership() {
    let f = Fixture::new().await;
    let (id, token) = f.app("ownership-loss").await;
    let c = f.h.db.connect().await;
    c.execute("UPDATE team_members SET role='member' WHERE team_id=(SELECT team_id FROM threads WHERE id=$1)", &[&f.thread]).await.unwrap();
    assert_eq!(
        f.ingest(id, &token).await.0,
        StatusCode::FORBIDDEN,
        "removed owner role must end write authority"
    );
    drop(c);
    f.h.db.drop_db().await;
}

#[tokio::test]
async fn secret_in_an_ingested_object_key_is_redactable() {
    use hearth_control::redaction::rules::{Matcher, RuleSet, default_profile};
    use hearth_control::redaction::scan::redact_json;
    let f = Fixture::new().await;
    let (id, token) = f.app("redaction").await;
    let secret = format!("{}{}", "ghp_", "Ab1Cd2Ef3Gh4Ij5Kl6Mn7Op8Qr9St0Uv1Wx2");
    let mut body = serde_json::Map::new();
    body.insert(secret.clone(), json!("example"));
    let (status, _, _) =
        f.h.call(
            "POST",
            &format!("/api/v1/apps/{id}/ingest"),
            Some(&token),
            Some(Value::Object(body)),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED);
    let c = f.h.db.connect().await;
    let row = c
        .query_one(
            "SELECT payload FROM thread_events WHERE thread_id=$1 AND kind='app.ingest'",
            &[&f.thread],
        )
        .await
        .unwrap();
    let payload: Value = row.get(0);
    let set = RuleSet::embedded().unwrap();
    let (_, ids) = default_profile().unwrap();
    let rules: Vec<_> = ids.iter().map(|id| set.rule(id).unwrap().clone()).collect();
    let matcher = Matcher::new(&rules, &set.global).unwrap();
    let (redacted, _) = redact_json(&matcher, &payload);
    assert!(
        !redacted.to_string().contains(&secret),
        "journal contents must be redaction-compatible"
    );
    drop(c);
    f.h.db.drop_db().await;
}

#[tokio::test]
async fn concurrent_ingest_is_deferred_by_redaction_and_scanned_on_retry() {
    use axum::body::Body;
    use axum::http::{Request, header};
    use hearth_control::principal::Principal;
    use hearth_control::redaction::{
        profiles,
        rules::{RuleSet, install},
        scan,
    };
    use std::time::Duration;
    use tower::ServiceExt;

    let f = Fixture::new().await;
    let (id, token) = f.app("race").await;
    assert_eq!(f.ingest(id, &token).await.0, StatusCode::CREATED);
    let mut setup = f.h.db.connect().await;
    install(&mut setup, &RuleSet::embedded().unwrap())
        .await
        .unwrap();
    let draft = profiles::create_default(&mut setup, &Principal::LocalAdmin)
        .await
        .unwrap();
    profiles::publish(&mut setup, &Principal::LocalAdmin, draft.id)
        .await
        .unwrap();
    let (profile, matcher) = profiles::load(&setup, draft.id).await.unwrap();
    let mut blocker = f.h.db.connect().await;
    let tx = blocker.transaction().await.unwrap();
    tx.query_one(
        "SELECT id FROM threads WHERE id=$1 FOR UPDATE",
        &[&f.thread],
    )
    .await
    .unwrap();
    let router = f.h.router.clone();
    let req = Request::builder()
        .method("POST")
        .uri(format!("/api/v1/apps/{id}/ingest"))
        .header(header::AUTHORIZATION, format!("Bearer {token}"))
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(r#"{"event":"overlap"}"#))
        .unwrap();
    let ingest = tokio::spawn(async move { router.oneshot(req).await.unwrap().status() });
    async fn wait_for_blocked(client: &tokio_postgres::Client, expected: i64) {
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                let count: i64 = client.query_one("SELECT count(*) FROM pg_stat_activity WHERE datname=current_database() AND wait_event_type='Lock' AND query LIKE '%WITH RECURSIVE lineage%'", &[]).await.unwrap().get(0);
                if count >= expected { break; }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        }).await.expect("both operations should wait on the held thread lock");
    }
    wait_for_blocked(&setup, 1).await;
    let mut scan_client = f.h.db.connect().await;
    let thread = f.thread;
    let scan = tokio::spawn(async move {
        let report = scan::scan_thread(
            &mut scan_client,
            &profile,
            &matcher,
            Uuid::new_v4(),
            None,
            thread,
        )
        .await
        .unwrap();
        (scan_client, profile, matcher, report)
    });
    wait_for_blocked(&setup, 2).await;
    tx.commit().await.unwrap();
    assert_eq!(ingest.await.unwrap(), StatusCode::CREATED);
    let (mut scan_client, profile, matcher, report) = scan.await.unwrap();
    assert!(
        report.busy.contains(&f.thread),
        "overlapping journal append must defer the scan: {report:?}"
    );
    let retry = scan::scan_thread(
        &mut scan_client,
        &profile,
        &matcher,
        Uuid::new_v4(),
        None,
        thread,
    )
    .await
    .unwrap();
    assert!(
        retry.busy.is_empty() && retry.stale == 0,
        "retry must complete: {retry:?}"
    );
    let unscanned: i64 = setup.query_one("SELECT count(*) FROM thread_events e LEFT JOIN redaction_receipts r ON r.table_name='thread_events' AND r.profile_id=$2 AND r.key=jsonb_build_object('thread_id',e.thread_id,'seq',e.seq) WHERE e.thread_id=$1 AND r.key IS NULL", &[&thread,&profile.id]).await.unwrap().get(0);
    assert_eq!(unscanned, 0, "retry must scan every retained event");
    drop(scan_client);
    drop(setup);
    f.h.db.drop_db().await;
}

#[tokio::test]
async fn restoring_machine_access_does_not_revive_an_old_grant() {
    let f = Fixture::new().await;
    let (id, token) = f.app("machine-restore").await;
    for role in ["viewer", "owner"] {
        let (status, body, _) =
            f.h.call(
                "PUT",
                "/api/v1/teams/acme/machines/dev/grants/root-admin%40example.test",
                Some(&f.login),
                Some(json!({"role":role})),
            )
            .await;
        assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
    }
    assert_eq!(
        f.ingest(id, &token).await.0,
        StatusCode::FORBIDDEN,
        "an old grant must stay revoked after access restoration"
    );
    f.h.db.drop_db().await;
}

#[tokio::test]
async fn restoring_team_ownership_does_not_revive_an_old_grant() {
    let f = Fixture::new().await;
    let (id, token) = f.app("team-restore").await;
    let second_owner = f.h.login("bob").await;
    let (status, body, _) =
        f.h.call(
            "POST",
            "/api/v1/teams/acme/members",
            Some(&f.login),
            Some(json!({"email":"bob@example.test","role":"owner"})),
        )
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
    for role in ["member", "owner"] {
        let (status, body, _) =
            f.h.call(
                "PATCH",
                "/api/v1/teams/acme/members/root-admin%40example.test",
                Some(&second_owner),
                Some(json!({"role":role})),
            )
            .await;
        assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
    }
    assert_eq!(
        f.ingest(id, &token).await.0,
        StatusCode::FORBIDDEN,
        "an old grant must stay revoked after ownership restoration"
    );
    f.h.db.drop_db().await;
}

#[tokio::test]
async fn invalid_token_cannot_wait_on_the_bound_thread_lock() {
    use axum::body::Body;
    use axum::http::{Request, header};
    use tower::ServiceExt;
    let f = Fixture::new().await;
    let (id, _) = f.app("invalid-token").await;
    let mut c = f.h.db.connect().await;
    let tx = c.transaction().await.unwrap();
    tx.query_one(
        "SELECT id FROM threads WHERE id=$1 FOR UPDATE",
        &[&f.thread],
    )
    .await
    .unwrap();
    let req = Request::builder()
        .method("POST")
        .uri(format!("/api/v1/apps/{id}/ingest"))
        .header(header::AUTHORIZATION, format!("Bearer {}", "x".repeat(43)))
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from("{}"))
        .unwrap();
    let router = f.h.router.clone();
    let mut task = tokio::spawn(async move { router.oneshot(req).await.unwrap().status() });
    let early = tokio::time::timeout(std::time::Duration::from_secs(1), &mut task).await;
    tx.commit().await.unwrap();
    let (completed, status) = match early {
        Ok(status) => (true, status.unwrap()),
        Err(_) => (false, task.await.unwrap()),
    };
    assert!(
        completed,
        "invalid credentials must be rejected without waiting for the thread lock"
    );
    assert_eq!(status, StatusCode::FORBIDDEN);
    drop(c);
    f.h.db.drop_db().await;
}

#[tokio::test]
async fn fully_receipted_fast_path_defers_a_concurrent_append() {
    use hearth_control::principal::Principal;
    use hearth_control::redaction::{
        profiles,
        rules::{RuleSet, install},
        scan,
    };
    use std::time::Duration;
    let f = Fixture::new().await;
    let (id, token) = f.app("fresh-receipts").await;
    assert_eq!(f.ingest(id, &token).await.0, StatusCode::CREATED);
    let mut setup = f.h.db.connect().await;
    install(&mut setup, &RuleSet::embedded().unwrap())
        .await
        .unwrap();
    let draft = profiles::create_default(&mut setup, &Principal::LocalAdmin)
        .await
        .unwrap();
    profiles::publish(&mut setup, &Principal::LocalAdmin, draft.id)
        .await
        .unwrap();
    let (profile, matcher) = profiles::load(&setup, draft.id).await.unwrap();
    let first = scan::scan_thread(
        &mut setup,
        &profile,
        &matcher,
        Uuid::new_v4(),
        None,
        f.thread,
    )
    .await
    .unwrap();
    assert!(first.busy.is_empty());
    setup.batch_execute("CREATE SCHEMA scan_gate; CREATE FUNCTION scan_gate.sha256(value bytea) RETURNS bytea LANGUAGE plpgsql AS $$ BEGIN PERFORM pg_advisory_lock(724615); PERFORM pg_advisory_unlock(724615); RETURN pg_catalog.sha256(value); END $$;").await.unwrap();
    let gate = f.h.db.connect().await;
    gate.query_one("SELECT pg_advisory_lock(724615)", &[])
        .await
        .unwrap();
    let mut scan_client = f.h.db.connect().await;
    scan_client
        .batch_execute("SET search_path=scan_gate,public,pg_catalog")
        .await
        .unwrap();
    let thread = f.thread;
    let scan_task = tokio::spawn(async move {
        scan::scan_thread(
            &mut scan_client,
            &profile,
            &matcher,
            Uuid::new_v4(),
            None,
            thread,
        )
        .await
        .unwrap()
    });
    tokio::time::timeout(Duration::from_secs(10),async {
        loop {
            let n:i64=setup.query_one("SELECT count(*) FROM pg_stat_activity WHERE datname=current_database() AND wait_event='advisory' AND query LIKE '%SELECT t, count(*)%'",&[]).await.unwrap().get(0);
            if n>0 {break;}
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }).await.expect("receipt query should reach the controlled advisory lock");
    assert_eq!(f.ingest(id, &token).await.0, StatusCode::CREATED);
    gate.query_one("SELECT pg_advisory_unlock(724615)", &[])
        .await
        .unwrap();
    let report = scan_task.await.unwrap();
    assert!(
        report.busy.contains(&thread),
        "a newly committed event must defer the fully-receipted scan: {report:?}"
    );
    drop(gate);
    drop(setup);
    f.h.db.drop_db().await;
}

#[tokio::test]
async fn deeply_nested_payload_is_rejected_without_panicking_or_appending() {
    let f = Fixture::new().await;
    let (id, token) = f.app("nested-limit").await;
    let mut body = json!("leaf");
    for _ in 0..50 {
        body = json!({"nested":body});
    }
    let (status, _, _) =
        f.h.call(
            "POST",
            &format!("/api/v1/apps/{id}/ingest"),
            Some(&token),
            Some(body),
        )
        .await;
    assert_eq!(
        status,
        StatusCode::BAD_REQUEST,
        "payloads too deep to store safely must fail normally"
    );
    let c = f.h.db.connect().await;
    let count: i64 = c
        .query_one(
            "SELECT count(*) FROM thread_events WHERE thread_id=$1 AND kind='app.ingest'",
            &[&f.thread],
        )
        .await
        .unwrap()
        .get(0);
    assert_eq!(count, 0);
    drop(c);
    f.h.db.drop_db().await;
}

#[tokio::test]
async fn team_owner_cannot_mint_grant_for_someone_elses_thread() {
    let f = Fixture::new().await;
    let _other = f.h.login("bob").await;
    let c = f.h.db.connect().await;
    c.execute(
        "UPDATE threads SET started_by=(SELECT id FROM users WHERE oidc_subject='bob') WHERE id=$1",
        &[&f.thread],
    )
    .await
    .unwrap();
    let (status, _, _) =
        f.h.call(
            "POST",
            "/api/v1/teams/acme/apps",
            Some(&f.login),
            Some(json!({"name":"not-starter","thread_id":f.thread})),
        )
        .await;
    assert_eq!(
        status,
        StatusCode::FORBIDDEN,
        "only the thread starter may mint its write grant"
    );
    drop(c);
    f.h.db.drop_db().await;
}

#[tokio::test]
async fn reprovisioning_does_not_revive_a_quarantined_app_grant() {
    let f = Fixture::new().await;
    let (id, token) = f.app("quarantine").await;
    let c = f.h.db.connect().await;
    let row = c
        .query_one(
            "SELECT machine_id,started_by FROM threads WHERE id=$1",
            &[&f.thread],
        )
        .await
        .unwrap();
    let machine: Uuid = row.get(0);
    let owner: Uuid = row.get(1);
    c.execute("INSERT INTO machine_accounts(machine_id,user_id) VALUES($1,$2) ON CONFLICT(machine_id,user_id) DO UPDATE SET reprovision_required=false",&[&machine,&owner]).await.unwrap();
    let serving = f.h.db.pool.get().await.unwrap();
    hearth_control::people::quarantine(&serving, machine)
        .await
        .unwrap();
    drop(serving);
    assert_eq!(
        f.ingest(id, &token).await.0,
        StatusCode::FORBIDDEN,
        "quarantine blocks ingest"
    );
    c.execute(
        "UPDATE machine_accounts SET reprovision_required=false WHERE machine_id=$1",
        &[&machine],
    )
    .await
    .unwrap();
    assert_eq!(
        f.ingest(id, &token).await.0,
        StatusCode::FORBIDDEN,
        "reprovisioning must not revive the old token"
    );
    drop(c);
    f.h.db.drop_db().await;
}

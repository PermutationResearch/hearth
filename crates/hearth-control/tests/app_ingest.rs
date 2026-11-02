//! App ingest authorizes the grant and appends to the thread journal.
mod common;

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
                Some(json!({"event":"coffee"})),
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
    assert_eq!(payload["body"]["event"], "coffee");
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

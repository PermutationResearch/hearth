use crate::common;

use common::TestDb;
use common::idp::{FakeIdp, ISSUER};
use hearth_control::auth::Auth;
use hearth_control::db;
use hearth_control::secret::sha256_hex;
use std::time::Duration;
use uuid::Uuid;

async fn seed(db: &TestDb) -> (Uuid, Uuid, Uuid) {
    let client = db.connect().await;
    let user = Uuid::new_v4();
    let current = Uuid::new_v4();
    let other = Uuid::new_v4();
    client
        .execute(
            "INSERT INTO users (id, oidc_issuer, oidc_subject) VALUES ($1, $2, $3)",
            &[&user, &ISSUER, &"subject"],
        )
        .await
        .unwrap();
    for (id, token) in [(current, "current"), (other, "other")] {
        client.execute("INSERT INTO sessions (id,user_id,token_sha256,expires_at,kind) VALUES ($1,$2,$3,clock_timestamp()+interval '1 hour','cli')", &[&id, &user, &sha256_hex(token)]).await.unwrap();
    }
    (user, current, other)
}

#[tokio::test]
async fn session_revocation_works_with_one_database_connection() {
    let db = TestDb::new().await;
    let (user, _, other) = seed(&db).await;
    let pool = db::pool(&db.url, 1).unwrap();
    let auth = Auth::new(pool.clone(), FakeIdp::new(), ISSUER, vec![], 1);
    let result =
        tokio::time::timeout(Duration::from_secs(2), auth.revoke_session(user, other)).await;
    assert!(
        result
            .expect("revocation must not wait for a second pool connection")
            .is_ok()
    );
    let client = db.connect().await;
    let third = Uuid::new_v4();
    client.execute("INSERT INTO sessions (id,user_id,token_sha256,expires_at,kind) VALUES ($1,$2,$3,clock_timestamp()+interval '1 hour','cli')", &[&third, &user, &sha256_hex("third")]).await.unwrap();
    drop(client);
    let result = tokio::time::timeout(
        Duration::from_secs(2),
        auth.revoke_other_sessions(user, "current"),
    )
    .await;
    assert_eq!(
        result
            .expect("bulk revocation must not wait for a second connection")
            .unwrap(),
        1
    );
    let client = db.connect().await;
    let audited: i64 = client
        .query_one(
            "SELECT count(*) FROM audit_events WHERE action='session.revoke'",
            &[],
        )
        .await
        .unwrap()
        .get(0);
    assert_eq!(audited, 2);
    drop(client);
    drop(auth);
    pool.close();
    db.drop_db().await;
}

#[tokio::test]
async fn audit_failure_rolls_back_each_revocation() {
    let db = TestDb::new().await;
    let (user, _, other) = seed(&db).await;
    let client = db.connect().await;
    client.batch_execute("CREATE FUNCTION reject_session_audit() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN RAISE EXCEPTION 'audit unavailable'; END $$; CREATE TRIGGER reject_session_audit BEFORE INSERT ON audit_events FOR EACH ROW WHEN (NEW.action = 'session.revoke') EXECUTE FUNCTION reject_session_audit();").await.unwrap();
    let auth = Auth::new(db.pool.clone(), FakeIdp::new(), ISSUER, vec![], 1);
    assert!(auth.revoke_session(user, other).await.is_err());
    let revoked: bool = client
        .query_one(
            "SELECT revoked_at IS NOT NULL FROM sessions WHERE id=$1",
            &[&other],
        )
        .await
        .unwrap()
        .get(0);
    assert!(
        !revoked,
        "one-session revocation must roll back with its audit"
    );
    assert!(auth.revoke_other_sessions(user, "current").await.is_err());
    let revoked: bool = client
        .query_one(
            "SELECT revoked_at IS NOT NULL FROM sessions WHERE id=$1",
            &[&other],
        )
        .await
        .unwrap()
        .get(0);
    assert!(!revoked, "bulk revocation must roll back with its audit");
    drop(auth);
    drop(client);
    db.drop_db().await;
}

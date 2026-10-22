use super::*;
use deadpool_postgres::Transaction;
use tokio_postgres::Client;

async fn wait_for_block(observer: &Client, blocker: i32) {
    tokio::time::timeout(Duration::from_secs(8), async {
        loop {
            let blocked: bool = observer.query_one(
                "SELECT EXISTS(SELECT 1 FROM pg_stat_activity WHERE datname=current_database() AND $1=ANY(pg_blocking_pids(pid)))",
                &[&blocker],
            ).await.unwrap().get(0);
            if blocked { break; }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }).await.expect("the production operation must reach the held database row lock");
}
async fn wait_for_expiry(observer: &Client, sql: &str, id: Uuid) {
    tokio::time::timeout(Duration::from_secs(8), async {
        loop {
            if observer
                .query_one(sql, &[&id])
                .await
                .unwrap()
                .get::<_, bool>(0)
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("real database time must pass the fixture deadline");
}
async fn release_after_session_expiry(tx: Transaction<'_>, observer: &Client, session: Uuid) {
    let blocker: i32 = tx
        .query_one("SELECT pg_backend_pid()", &[])
        .await
        .unwrap()
        .get(0);
    wait_for_block(observer, blocker).await;
    assert!(
        observer
            .query_one(
                "SELECT expires_at>clock_timestamp() FROM provider_runtime_sessions WHERE id=$1",
                &[&session]
            )
            .await
            .unwrap()
            .get::<_, bool>(0),
        "the operation must block while its session is still live"
    );
    wait_for_expiry(
        observer,
        "SELECT expires_at<=clock_timestamp() FROM provider_runtime_sessions WHERE id=$1",
        session,
    )
    .await;
    tx.commit().await.unwrap();
}
async fn release_after_idle_expiry(tx: Transaction<'_>, observer: &Client, reservation: Uuid) {
    let blocker: i32 = tx
        .query_one("SELECT pg_backend_pid()", &[])
        .await
        .unwrap()
        .get(0);
    wait_for_block(observer, blocker).await;
    assert!(observer.query_one("SELECT last_activity_at+make_interval(secs=>idle_timeout_secs)>clock_timestamp() FROM gateway_reservations WHERE id=$1",&[&reservation]).await.unwrap().get::<_,bool>(0),
        "the operation must reach its attempt lock before the idle deadline");
    wait_for_expiry(observer,"SELECT last_activity_at+make_interval(secs=>idle_timeout_secs)<=clock_timestamp() FROM gateway_reservations WHERE id=$1",reservation).await;
    tx.commit().await.unwrap();
}
async fn scope_after_authority_wait(account: bool) {
    let f = fixture().await;
    let mut blocker = f.db.connect().await;
    let observer = f.db.connect().await;
    blocker.execute("UPDATE provider_runtime_sessions SET expires_at=clock_timestamp()+interval '3 seconds' WHERE id=$1",&[&f.lease.scope().session]).await.unwrap();
    let tx = blocker.transaction().await.unwrap();
    if account {
        tx.query_one(
            "SELECT user_id FROM machine_accounts WHERE machine_id=$1 AND user_id=$2 FOR UPDATE",
            &[&f.machine, &f.person],
        )
        .await
        .unwrap();
    } else {
        tx.query_one(
            "SELECT user_id FROM team_members WHERE team_id=$1 AND user_id=$2 FOR UPDATE",
            &[&f.team, &f.person],
        )
        .await
        .unwrap();
    }
    let (result, ()) = tokio::join!(
        f.accounting.authorize_scope(&f.lease, f.machine),
        release_after_session_expiry(tx, &observer, f.lease.scope().session),
    );
    assert!(
        result.is_err(),
        "a scope cannot be minted after expiry while waiting for authority SHARE locks"
    );
}

#[tokio::test]
async fn scope_expiring_while_account_share_lock_waits_is_rejected() {
    scope_after_authority_wait(true).await;
}
#[tokio::test]
async fn scope_expiring_while_membership_share_lock_waits_is_rejected() {
    scope_after_authority_wait(false).await;
}

#[tokio::test]
async fn settlement_waiting_on_attempt_lock_cannot_release_an_expired_idle_charge() {
    let f = fixture().await;
    f.limits(100, 100).await;
    let scope = f.scope().await;
    let r = admitted(
        f.accounting
            .reserve(&scope, Uuid::new_v4(), 60, Duration::from_secs(3))
            .await
            .unwrap(),
    );
    let mut blocker = f.db.connect().await;
    let observer = f.db.connect().await;
    let tx = blocker.transaction().await.unwrap();
    tx.query_one(
        "SELECT id FROM gateway_reservations WHERE id=$1 FOR UPDATE",
        &[&r.id()],
    )
    .await
    .unwrap();
    let (result, ()) = tokio::join!(
        f.accounting.settle(&r, CallOutcome::Ok, Some(usage(1))),
        release_after_idle_expiry(tx, &observer, r.id()),
    );
    assert!(
        result.is_err(),
        "a lock wait past idleness cannot create a late exact refund"
    );
    assert_eq!(f.accounting.recover().await.unwrap(), 1);
    let terminal = f.accounting.finalization(&r).await.unwrap().unwrap();
    assert_eq!(
        (terminal.kind, terminal.charged_micros),
        (FinalizationKind::Abandoned, 60)
    );
}

#[tokio::test]
async fn activity_waiting_on_attempt_lock_cannot_revive_an_expired_idle_attempt() {
    let f = fixture().await;
    f.limits(100, 100).await;
    let scope = f.scope().await;
    let r = admitted(
        f.accounting
            .reserve(&scope, Uuid::new_v4(), 60, Duration::from_secs(3))
            .await
            .unwrap(),
    );
    let mut blocker = f.db.connect().await;
    let observer = f.db.connect().await;
    let tx = blocker.transaction().await.unwrap();
    let before: std::time::SystemTime = tx
        .query_one(
            "SELECT last_activity_at FROM gateway_reservations WHERE id=$1 FOR UPDATE",
            &[&r.id()],
        )
        .await
        .unwrap()
        .get(0);
    let (result, ()) = tokio::join!(
        f.accounting.touch(&r, &scope),
        release_after_idle_expiry(tx, &observer, r.id()),
    );
    assert!(
        result.is_err(),
        "activity cannot revive an attempt that expired while waiting for its lock"
    );
    let after: std::time::SystemTime = observer
        .query_one(
            "SELECT last_activity_at FROM gateway_reservations WHERE id=$1",
            &[&r.id()],
        )
        .await
        .unwrap()
        .get(0);
    assert_eq!(after, before, "rejected activity must not extend retention");
}

#[tokio::test]
async fn activity_waiting_on_attempt_lock_rechecks_expired_execution_authority() {
    let f = fixture().await;
    f.limits(100, 100).await;
    let mut blocker = f.db.connect().await;
    blocker.execute("UPDATE provider_runtime_sessions SET expires_at=clock_timestamp()+interval '3 seconds' WHERE id=$1",&[&f.lease.scope().session]).await.unwrap();
    let scope = f.scope().await;
    let r = f.reserve(&scope, 60).await;
    let observer = f.db.connect().await;
    let tx = blocker.transaction().await.unwrap();
    let before: std::time::SystemTime = tx
        .query_one(
            "SELECT last_activity_at FROM gateway_reservations WHERE id=$1 FOR UPDATE",
            &[&r.id()],
        )
        .await
        .unwrap()
        .get(0);
    let (result, ()) = tokio::join!(
        f.accounting.touch(&r, &scope),
        release_after_session_expiry(tx, &observer, f.lease.scope().session),
    );
    assert!(
        result.is_err(),
        "a live idle deadline cannot substitute for expired execution authority"
    );
    let after: std::time::SystemTime = observer
        .query_one(
            "SELECT last_activity_at FROM gateway_reservations WHERE id=$1",
            &[&r.id()],
        )
        .await
        .unwrap()
        .get(0);
    assert_eq!(after, before);
}

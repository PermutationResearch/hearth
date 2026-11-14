//! One accounting process manages distinct immutable thread run owners.
use super::*;

#[tokio::test]
async fn thread_recovery_leaves_gateway_reservations_to_the_accounting_owner() {
    let f = fixture().await;
    f.limits(100, 100).await;
    let scope = f.scope().await;
    let reservation = f.reserve(&scope, 30).await;
    let thread = f.lease.scope().thread;
    let client = f.db.connect().await;
    client
        .execute(
            "UPDATE threads SET lease_expires_at = clock_timestamp() - interval '1 second' WHERE id = $1",
            &[&thread],
        )
        .await
        .unwrap();

    let models = hearth_control::models::Models::from_config(&[], None, None).unwrap();
    let threads =
        hearth_control::threads::Threads::new(f.db.pool.clone(), models, Duration::from_secs(30));
    assert_eq!(
        threads
            .recover()
            .await
            .expect("thread recovery must not settle gateway calls"),
        1
    );
    tokio::time::timeout(Duration::from_secs(10), threads.idle_for_tests())
        .await
        .expect("recovered work must finish");
    let row = client
        .query_one(
            "SELECT c.outcome, EXISTS(SELECT 1 FROM gateway_finalizations WHERE reservation_id = r.id) FROM gateway_reservations r JOIN model_calls c ON c.id = r.model_call_id WHERE r.id = $1",
            &[&reservation.id()],
        )
        .await
        .unwrap();
    assert_eq!(row.get::<_, Option<String>>(0), None);
    assert!(!row.get::<_, bool>(1));
}
async fn additional_run(f: &Fixture, owner: &str) -> SessionLease {
    let c = f.db.connect().await;
    let thread = Uuid::new_v4();
    let binding: serde_json::Value = c
        .query_one(
            "SELECT provider_binding FROM threads WHERE id=$1",
            &[&f.lease.scope().thread],
        )
        .await
        .unwrap()
        .get(0);
    c.execute("INSERT INTO threads(id,team_id,machine_id,started_by,title,model,profile_digest,provider,provider_binding,workdir,state,lease_owner,lease_expires_at) VALUES($1,$2,$3,$4,'other native run','managed','fixture','synthetic',$5,'/home/alice/project','running',$6,clock_timestamp()+interval '5 minutes')",&[&thread,&f.team,&f.machine,&f.person,&binding,&owner]).await.unwrap();
    for (seq, kind, actor, user) in [
        (1i64, "user.message", "user", Some(f.person)),
        (2, "turn.started", "system", None),
    ] {
        let machine_seq: i64 = c
            .query_one(
                "UPDATE machine_event_counters SET seq=seq+1 WHERE machine_id=$1 RETURNING seq",
                &[&f.machine],
            )
            .await
            .unwrap()
            .get(0);
        c.execute("INSERT INTO thread_events(thread_id,seq,machine_id,machine_seq,actor_kind,actor_user,kind,payload) VALUES($1,$2,$3,$4,$5,$6,$7,'{}')",&[&thread,&seq,&f.machine,&machine_seq,&actor,&user,&kind]).await.unwrap();
    }
    let store = ProviderSessions::new(
        f.db.pool.clone(),
        owner,
        ProviderRegistry::synthetic_fixture(),
        Duration::from_secs(30),
    )
    .unwrap();
    store.begin(thread).await.unwrap()
}
#[tokio::test]
async fn one_process_accounting_authorizes_two_distinct_live_run_owners() {
    let f = fixture().await;
    let second = additional_run(&f, "separate-run-owner").await;
    let manager = GatewayAccounting::new(f.db.pool.clone(), "one-control-process").unwrap();
    let first = manager
        .authorize_scope(&f.lease, f.machine)
        .await
        .expect("a process-owned manager must authorize its first matching live run owner");
    let other = manager
        .authorize_scope(&second, f.machine)
        .await
        .expect("a shared process manager must authorize a second distinct matching run owner");
    assert_ne!(first.scope().run, other.scope().run);
    assert_ne!(first.scope().session, other.scope().session);
    f.db.connect()
        .await
        .execute(
            "UPDATE threads SET lease_owner='superseding-run' WHERE id=$1",
            &[&second.scope().thread],
        )
        .await
        .unwrap();
    assert!(
        manager.authorize_scope(&second, f.machine).await.is_err(),
        "a recorded owner no longer matching the thread must remain fenced"
    );
}
#[tokio::test]
async fn same_process_recovery_preserves_both_live_runs_and_their_manager_reservations() {
    let f = fixture().await;
    f.limits(100, 100).await;
    let second = additional_run(&f, "another-run-owner").await;
    let manager = GatewayAccounting::new(f.db.pool.clone(), "one-control-process").unwrap();
    let a = manager
        .authorize_scope(&f.lease, f.machine)
        .await
        .expect("manager authority must not be confused with run ownership");
    let b = manager.authorize_scope(&second, f.machine).await.unwrap();
    let ra=admitted(manager.reserve(&a,Uuid::new_v4(),30,Duration::from_secs(30)).await.expect("process-owned reservation must bind immutable run scope without equating their different owners"));
    let rb = admitted(
        manager
            .reserve(&b, Uuid::new_v4(), 30, Duration::from_secs(30))
            .await
            .unwrap(),
    );
    assert_eq!(
        manager.recover().await.unwrap(),
        0,
        "same-process recovery must not classify another live run as a dead accounting process"
    );
    manager
        .settle(&ra, CallOutcome::Ok, Some(usage(1)))
        .await
        .unwrap();
    manager
        .settle(&rb, CallOutcome::Ok, Some(usage(2)))
        .await
        .unwrap();
    let count: i64 =
        f.db.connect()
            .await
            .query_one(
                "SELECT count(*) FROM gateway_reservations WHERE id=ANY($1)",
                &[&vec![ra.id(), rb.id()]],
            )
            .await
            .unwrap()
            .get(0);
    assert_eq!(count, 2);
}

#[tokio::test]
async fn independent_live_managers_preserve_each_others_reservations() {
    let f = fixture().await;
    f.limits(100, 100).await;
    // Equal diagnostic labels do not confer shared process ownership.
    let other = GatewayAccounting::new(f.db.pool.clone(), "gateway-tests").unwrap();
    let scope = f.scope().await;
    let first = f.reserve(&scope, 30).await;
    let second = admitted(
        other
            .reserve(&scope, Uuid::new_v4(), 30, Duration::from_secs(30))
            .await
            .unwrap(),
    );
    assert_eq!(other.recover().await.unwrap(), 0);
    assert_eq!(f.accounting.recover().await.unwrap(), 0);
    f.accounting
        .settle(&first, CallOutcome::Ok, Some(usage(1)))
        .await
        .unwrap();
    other
        .settle(&second, CallOutcome::Ok, Some(usage(2)))
        .await
        .unwrap();
}

#[tokio::test]
async fn dropping_the_last_accounting_owner_makes_its_pending_work_recoverable() {
    let f = fixture().await;
    f.limits(100, 100).await;
    let scope = f.scope().await;
    let owner = GatewayAccounting::new(f.db.pool.clone(), "short-lived").unwrap();
    let reservation = admitted(
        owner
            .reserve(&scope, Uuid::new_v4(), 30, Duration::from_secs(30))
            .await
            .unwrap(),
    );
    let clone = owner.clone();
    drop(owner);
    assert_eq!(
        f.accounting.recover().await.unwrap(),
        0,
        "a surviving clone still owns its work"
    );
    drop(clone);
    let recovered = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if f.accounting.recover().await.unwrap() == 1 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await;
    assert!(
        recovered.is_ok(),
        "dropping the dedicated client must release its database lock"
    );
    assert_eq!(f.accounting.recover().await.unwrap(), 0);
    let kind: String =
        f.db.connect()
            .await
            .query_one(
                "SELECT kind FROM gateway_finalizations WHERE reservation_id=$1",
                &[&reservation.id()],
            )
            .await
            .unwrap()
            .get(0);
    assert_eq!(kind, "abandoned");
}

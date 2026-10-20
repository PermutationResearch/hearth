//! Component lifecycle evidence: no HTTP model stream can perform recovery.
use super::support::*;
use hearth_control::gateway_accounting::{Admission, FinalizationKind, Reservation};

async fn orphan(f: &Fixture, token: &str) -> (GatewayAccounting, Reservation) {
    let accounting = GatewayAccounting::new(f.db.pool.clone(), "control-tests").unwrap();
    let scope = f.grants().verify(token, f.machine).await.unwrap();
    let admitted = accounting
        .reserve(&scope, Uuid::new_v4(), 20000, Duration::from_secs(1))
        .await
        .unwrap();
    let Admission::Reserved(reservation) = admitted else {
        panic!("fixture must fund its pending attempt");
    };
    assert!(reservation.fresh());
    assert!(
        accounting
            .finalization(&reservation)
            .await
            .unwrap()
            .is_none()
    );
    (accounting, reservation)
}
async fn expired(f: &Fixture, reservation: &Reservation) -> bool {
    let db = f.db.connect().await;
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            let expired:bool=db.query_one(
                "SELECT last_activity_at+make_interval(secs=>idle_timeout_secs)<=clock_timestamp()
                 FROM gateway_reservations WHERE id=$1",&[&reservation.id()]
            ).await.unwrap().get(0);
            if expired {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .is_ok()
}

#[tokio::test]
async fn manager_startup_recovery_blocks_admission_until_the_durable_orphan_is_classified() {
    let f = fixture(ModelApi::OpenaiResponses).await;
    let mut upstream = Upstream::start(completed()).await;
    // Obtain a real lease/grant/budgets, then join the warm-up manager before
    // creating an orphan. It cannot recover the subsequent pending attempt.
    let (warm, token) = f
        .proxy(&upstream, ModelApi::OpenaiResponses, limits())
        .await;
    warm.shutdown().await.unwrap();
    let (accounting, reservation) = orphan(&f, &token).await;
    let elapsed = expired(&f, &reservation).await;
    let blocker = f.db.connect().await;
    let key = 0x4845_4152_5448_i64;
    let pid: i32 = blocker
        .query_one("SELECT pg_backend_pid(),pg_advisory_lock($1)", &[&key])
        .await
        .unwrap()
        .get(0);
    blocker
        .batch_execute(&format!(
            "CREATE FUNCTION block_startup_recovery() RETURNS trigger LANGUAGE plpgsql AS $$
         BEGIN PERFORM pg_advisory_xact_lock({key}); RETURN NEW; END $$;
         CREATE TRIGGER block_startup_recovery BEFORE INSERT ON gateway_finalizations
         FOR EACH ROW EXECUTE FUNCTION block_startup_recovery();"
        ))
        .await
        .unwrap();
    let models = Models::from_config(
        &[f.config(&upstream, ModelApi::OpenaiResponses)],
        None,
        None,
    )
    .unwrap();
    let proxy =
        GatewayProxy::for_machine(f.machine, f.grants(), accounting.clone(), models, limits())
            .unwrap();
    let mut admission = Box::pin(send(&proxy, &token, "GET", "/v1/models", vec![], &[]));
    // Poll admission from the beginning while observing the public DB lock
    // graph. Otherwise a later periodic recovery could hide missing startup
    // ordering by blocking the manager before an unpolled request was sent.
    let observed=tokio::time::timeout(Duration::from_secs(3),async {
        loop {
            tokio::select! {
                biased;
                response=admission.as_mut()=>return (false,Some(response)),
                _=tokio::time::sleep(Duration::from_millis(10))=>{
                    let blocked:bool=blocker.query_one(
                        "SELECT EXISTS(SELECT 1 FROM pg_stat_activity
                         WHERE datname=current_database() AND $1=ANY(pg_blocking_pids(pid)))",&[&pid]
                    ).await.unwrap().get(0);
                    if blocked {return (true,None);}
                },
            }
        }
    }).await;
    let (blocked, mut response) = observed.unwrap_or((false, None));
    let pending = if blocked {
        match tokio::time::timeout(Duration::from_millis(100), admission.as_mut()).await {
            Ok(early) => {
                response = Some(early);
                false
            }
            Err(_) => true,
        }
    } else {
        false
    };
    let early_reply = response.is_some();
    // Release before assertions so every branch can join owned work.
    blocker
        .query_one("SELECT pg_advisory_unlock($1)", &[&key])
        .await
        .unwrap();
    if response.is_none() {
        response = tokio::time::timeout(Duration::from_secs(3), admission.as_mut())
            .await
            .ok();
    }
    drop(admission);
    let status = if let Some(response) = response {
        let status = response.status();
        let _ = response.into_body().collect().await;
        Some(status)
    } else {
        None
    };
    let report = finish(&proxy, &mut upstream).await;
    let retained = accounting.finalization(&reservation).await.unwrap();
    let seen = upstream.seen().await;
    f.db.drop_db().await;
    assert!(
        elapsed,
        "the orphan must really be idle-expired in PostgreSQL"
    );
    assert!(
        !early_reply,
        "admission replied before startup recovery was allowed to finish"
    );
    assert!(
        blocked,
        "startup recovery must reach the held finalization lock before admission"
    );
    assert!(
        pending,
        "admission replied while startup recovery was still blocked"
    );
    assert_eq!(status, Some(StatusCode::OK));
    assert_eq!(retained.unwrap().kind, FinalizationKind::Abandoned);
    assert!(report.recovered >= 1);
    assert_eq!(report.completed, 0, "no HTTP model attempt ran");
    assert!(seen.is_empty());
}

#[tokio::test]
async fn manager_periodic_recovery_classifies_an_orphan_without_any_http_model_stream() {
    let f = fixture(ModelApi::OpenaiResponses).await;
    let mut upstream = Upstream::start(completed()).await;
    let (proxy, token) = f
        .proxy(&upstream, ModelApi::OpenaiResponses, limits())
        .await;
    // This metadata response proves startup admission has finished before the
    // new pending attempt exists. Only the periodic owner can classify it.
    let ready = send(&proxy, &token, "GET", "/v1/models", vec![], &[]).await;
    let ready_status = ready.status();
    let _ = ready.into_body().collect().await;
    let (accounting, reservation) = orphan(&f, &token).await;
    let elapsed = expired(&f, &reservation).await;
    let retained = tokio::time::timeout(Duration::from_secs(4), async {
        loop {
            if let Some(result) = accounting.finalization(&reservation).await.unwrap() {
                return result;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .ok();
    let report = finish(&proxy, &mut upstream).await;
    let counts = f.counts().await;
    let seen = upstream.seen().await;
    f.db.drop_db().await;
    assert_eq!(ready_status, StatusCode::OK);
    assert!(elapsed, "wait for actual database idle expiry");
    let retained =
        retained.expect("the manager did not recover its idle orphan without a stream finalizer");
    assert_eq!(retained.kind, FinalizationKind::Abandoned);
    assert_eq!(retained.charged_micros, 20000);
    assert_eq!(counts, (1, 1));
    assert!(report.recovered >= 1);
    assert_eq!(report.completed, 0);
    assert!(seen.is_empty());
}

use super::*;

#[tokio::test]
async fn admission_uses_one_database_instant_and_utc_budget_month() {
    let f = fixture().await;
    f.limits(100, 100).await;
    let r = f.reserve(&f.scope().await, 60).await;
    let row = f.db.connect().await.query_one(
        "SELECT c.started_at=r.created_at, r.month=date_trunc('month',c.started_at AT TIME ZONE 'UTC')::date FROM model_calls c JOIN gateway_reservations r ON r.model_call_id=c.id WHERE r.id=$1",
        &[&r.id()],
    ).await.unwrap();
    assert!(
        row.get::<_, bool>(0),
        "ledger and reservation must persist the same admission instant"
    );
    assert!(
        row.get::<_, bool>(1),
        "the locked budget period must match the admitted call period"
    );
}

// Direct database writes exercise the deferred integrity boundary, independently
// of the well-behaved accounting API. No clock or existing evidence is changed.
async fn copied_attempt_commits(
    f: &Fixture,
    source: &Reservation,
    purpose: &str,
    wrong_month: bool,
    wrong_instant: bool,
) -> bool {
    let mut c = f.db.connect().await;
    let tx = c.transaction().await.unwrap();
    let call: i64 = tx.query_one("INSERT INTO model_calls(started_at,thread_id,team_id,machine_id,user_id,purpose,model,owner)
        SELECT started_at,thread_id,team_id,machine_id,user_id,$2,model,owner FROM model_calls WHERE id=$1 RETURNING id",
        &[&source.model_call(),&purpose]).await.unwrap().get(0);
    tx.execute("INSERT INTO gateway_reservations(id,model_call_id,session_id,thread_id,team_id,machine_id,person_id,run_id,epoch,provider,model_route,owner,month,reserved_micros,idle_timeout_secs,created_at,last_activity_at)
        SELECT $1,$2,r.session_id,r.thread_id,r.team_id,r.machine_id,r.person_id,r.run_id,r.epoch,r.provider,r.model_route,r.owner,
          (date_trunc('month',c.started_at AT TIME ZONE 'UTC')+CASE WHEN $3 THEN interval '1 month' ELSE interval '0' END)::date,
          r.reserved_micros,r.idle_timeout_secs,c.started_at+CASE WHEN $4 THEN interval '1 microsecond' ELSE interval '0' END,clock_timestamp()
        FROM gateway_reservations r JOIN model_calls c ON c.id=$2 WHERE r.id=$5",
        &[&Uuid::new_v4(),&call,&wrong_month,&wrong_instant,&source.id()]).await.unwrap();
    tx.commit().await.is_ok()
}

#[tokio::test]
async fn schema_refuses_reservation_attachment_to_a_nongateway_call() {
    let f = fixture().await;
    f.limits(100, 100).await;
    let r = f.reserve(&f.scope().await, 60).await;
    assert!(
        !copied_attempt_commits(&f, &r, "turn", false, false).await,
        "a nongateway ledger row cannot acquire a pending gateway reservation"
    );
}

#[tokio::test]
async fn schema_refuses_an_admission_month_different_from_the_call() {
    let f = fixture().await;
    f.limits(100, 100).await;
    let r = f.reserve(&f.scope().await, 60).await;
    assert!(
        !copied_attempt_commits(&f, &r, "gateway", true, false).await,
        "budget month must be the UTC month of the shared admission instant"
    );
}

#[tokio::test]
async fn schema_refuses_an_admission_instant_different_from_the_call() {
    let f = fixture().await;
    f.limits(100, 100).await;
    let r = f.reserve(&f.scope().await, 60).await;
    assert!(
        !copied_attempt_commits(&f, &r, "gateway", false, true).await,
        "ledger and reservation must share their immutable admission timestamp"
    );
}

#[tokio::test]
async fn schema_refuses_terminal_measurements_different_from_retained_evidence() {
    let f = fixture().await;
    f.limits(100, 100).await;
    let r = f.reserve(&f.scope().await, 60).await;
    let mut c = f.db.connect().await;
    let tx = c.transaction().await.unwrap();
    let evidence = json!({"input_tokens":10,"output_tokens":20,"cache_read_tokens":0,"cache_write_tokens":0,"total_tokens":30,"cost_micros":30});
    tx.execute("INSERT INTO gateway_finalizations(reservation_id,kind,outcome,charged_micros,usage) VALUES($1,'exact','ok',30,$2)", &[&r.id(),&evidence]).await.unwrap();
    hearth_control::ledger::finish(
        &tx,
        r.model_call(),
        hearth_control::ledger::Outcome::Ok,
        Some(&Usage {
            input_tokens: Some(11),
            total_tokens: 31,
            ..usage(30)
        }),
        None,
    )
    .await
    .unwrap();
    assert!(
        tx.commit().await.is_err(),
        "equal cost does not excuse contradictory token evidence"
    );
}

#[tokio::test]
async fn settlement_rejects_inconsistent_responses_totals_before_terminal_mutation() {
    let f = fixture().await;
    f.limits(100, 100).await;
    let scope = f.scope().await;
    let r = f.reserve(&scope, 60).await;
    assert!(
        f.accounting
            .settle(
                &r,
                CallOutcome::Ok,
                Some(Usage {
                    total_tokens: 31,
                    ..usage(30)
                })
            )
            .await
            .is_err(),
        "Responses input already includes cached tokens, so total must equal input plus output"
    );
    assert_eq!(
        f.accounting
            .settle(&r, CallOutcome::Ok, Some(usage(30)))
            .await
            .unwrap()
            .charged_micros,
        30,
        "rejected evidence must leave the attempt available for valid settlement"
    );
}

#[tokio::test]
async fn settlement_rejects_responses_cache_counts_above_measured_input() {
    let f = fixture().await;
    f.limits(100, 100).await;
    let scope = f.scope().await;
    let r = f.reserve(&scope, 60).await;
    assert!(
        f.accounting
            .settle(
                &r,
                CallOutcome::Ok,
                Some(Usage {
                    cache_read_tokens: Some(11),
                    ..usage(30)
                })
            )
            .await
            .is_err(),
        "cached tokens are a subset of Responses input, never additional invented input"
    );
    f.accounting
        .settle(&r, CallOutcome::Ok, Some(usage(30)))
        .await
        .unwrap();
}

#[tokio::test]
async fn absent_optional_responses_cache_counts_do_not_make_known_usage_unknown() {
    let f = fixture().await;
    f.limits(100, 100).await;
    let r = f.reserve(&f.scope().await, 60).await;
    let result = f
        .accounting
        .settle(
            &r,
            CallOutcome::Ok,
            Some(Usage {
                cache_read_tokens: None,
                cache_write_tokens: None,
                ..usage(30)
            }),
        )
        .await
        .unwrap();
    assert_eq!(
        (result.kind, result.charged_micros),
        (FinalizationKind::Exact, 30)
    );
}

#[tokio::test]
async fn anthropic_settlement_counts_separately_reported_cache_input_once() {
    let f = fixture_for_api(ModelApi::AnthropicMessages).await;
    f.limits(100, 100).await;
    let scope = f.scope().await;
    assert_eq!(scope.model_api(), ModelApi::AnthropicMessages);
    let r = f.reserve(&scope, 60).await;
    let measured = Usage {
        cache_read_tokens: Some(3),
        cache_write_tokens: Some(4),
        total_tokens: 37,
        ..usage(30)
    };
    assert!(
        f.accounting
            .settle(
                &r,
                CallOutcome::Ok,
                Some(Usage {
                    total_tokens: 30,
                    ..measured
                })
            )
            .await
            .is_err(),
        "Anthropic total includes input, separately reported cache reads/writes, and output"
    );
    f.accounting
        .settle(&r, CallOutcome::Ok, Some(measured))
        .await
        .unwrap();
    let tokens: i64 =
        f.db.connect()
            .await
            .query_one(
                "SELECT tokens_used FROM threads WHERE id=$1",
                &[&scope.scope().thread],
            )
            .await
            .unwrap()
            .get(0);
    assert_eq!(tokens, 37);
}

#[tokio::test]
async fn receipt_status_reads_only_retained_pending_settled_or_recovered_evidence() {
    let f = fixture().await;
    f.limits(1000, 1000).await;
    let scope = f.scope().await;
    let r = f.reserve(&scope, 60).await;
    assert_eq!(f.accounting.finalization(&r).await.unwrap(), None);
    let settled = f
        .accounting
        .settle(&r, CallOutcome::Ok, Some(usage(30)))
        .await
        .unwrap();
    assert_eq!(f.accounting.finalization(&r).await.unwrap(), Some(settled));
    let pending = admitted(
        f.accounting
            .reserve(&scope, Uuid::new_v4(), 60, Duration::from_secs(1))
            .await
            .unwrap(),
    );
    let other = GatewayAccounting::new(f.db.pool.clone(), "replacement-control").unwrap();
    assert!(
        other.finalization(&pending).await.is_err(),
        "another owner cannot inspect a receipt as its own"
    );
    assert_eq!(
        other.recover().await.unwrap(),
        0,
        "a live owner's pending work is not another instance's to recover"
    );
    // Its idle deadline ends it whoever recovers; its owner then reads that.
    tokio::time::sleep(Duration::from_millis(1_100)).await;
    assert_eq!(other.recover().await.unwrap(), 1);
    let recovered = f
        .accounting
        .finalization(&pending)
        .await
        .unwrap()
        .expect("recovery appended actual terminal evidence");
    assert_eq!(
        (recovered.kind, recovered.charged_micros),
        (FinalizationKind::Abandoned, 60)
    );
}

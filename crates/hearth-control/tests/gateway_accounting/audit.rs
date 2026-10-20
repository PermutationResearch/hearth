use super::*;

#[tokio::test]
async fn legacy_unreserved_zero_cost_does_not_prove_free_native_capacity() {
    let f = fixture().await;
    f.limits(100, 100).await;
    let scope = f.scope().await;
    // A paired exact zero has measured evidence, unlike a historical sentinel.
    let proven = f.reserve(&scope, 60).await;
    let exact = f
        .accounting
        .settle(&proven, CallOutcome::Ok, Some(usage(0)))
        .await
        .unwrap();
    assert_eq!(
        (exact.kind, exact.charged_micros),
        (FinalizationKind::Exact, 0)
    );
    let still_available = f.reserve(&scope, 1).await;
    f.accounting
        .settle(&still_available, CallOutcome::Ok, Some(usage(0)))
        .await
        .unwrap();
    f.db.connect().await.execute("INSERT INTO model_calls(thread_id,team_id,machine_id,user_id,purpose,model,owner,outcome,finished_at,input_tokens,output_tokens,cost_micros)
        VALUES($1,$2,$3,$4,'turn','managed','legacy-control','ok',clock_timestamp(),10,20,0)",
        &[&scope.scope().thread,&f.team,&f.machine,&f.person]).await.unwrap();
    assert_eq!(
        f.accounting
            .reserve(&scope, Uuid::new_v4(), 1, Duration::from_secs(30))
            .await
            .unwrap(),
        Admission::Refused(BudgetRefusal::UnknownHistoricalCost),
        "unreserved historical zero is uncertain cost, even when its token counts are complete"
    );
}

#[tokio::test]
async fn partially_measured_priced_history_does_not_prove_native_capacity() {
    for (input, output) in [(Some(10_i64), None), (None, Some(20_i64))] {
        let f = fixture().await;
        f.limits(100, 100).await;
        let scope = f.scope().await;
        f.db.connect().await.execute("INSERT INTO model_calls(thread_id,team_id,machine_id,user_id,purpose,model,owner,outcome,finished_at,input_tokens,output_tokens,cost_micros)
            VALUES($1,$2,$3,$4,'turn','managed','legacy-control','ok',clock_timestamp(),$5,$6,25)",
            &[&scope.scope().thread,&f.team,&f.machine,&f.person,&input,&output]).await.unwrap();
        assert_eq!(
            f.accounting
                .reserve(&scope, Uuid::new_v4(), 1, Duration::from_secs(30))
                .await
                .unwrap(),
            Admission::Refused(BudgetRefusal::UnknownHistoricalCost),
            "a legacy price with input={input:?}, output={output:?} lacks complete measurement evidence"
        );
    }
}

#[tokio::test]
async fn schema_keeps_pending_gateway_measurements_unknown_until_atomic_settlement() {
    let f = fixture().await;
    f.limits(100, 100).await;
    let scope = f.scope().await;
    let r = f.reserve(&scope, 60).await;
    let mut c = f.db.connect().await;
    let clean: bool = c
        .query_one(
            "SELECT outcome IS NULL AND input_tokens IS NULL AND output_tokens IS NULL
        AND cache_read_tokens IS NULL AND cache_write_tokens IS NULL AND cost_micros IS NULL
        FROM model_calls WHERE id=$1",
            &[&r.model_call()],
        )
        .await
        .unwrap()
        .get(0);
    assert!(
        clean,
        "a clean pending gateway call must commit with its conservative reservation"
    );
    for assignment in [
        "cost_micros=-1",
        "cost_micros=1",
        "input_tokens=1",
        "output_tokens=0",
        "cache_read_tokens=0",
        "cache_write_tokens=1",
    ] {
        let tx = c.transaction().await.unwrap();
        let write = tx
            .execute(
                &format!("UPDATE model_calls SET {assignment} WHERE id=$1"),
                &[&r.model_call()],
            )
            .await;
        let accepted = match write {
            Ok(count) => {
                assert_eq!(count, 1);
                tx.commit().await.is_ok()
            }
            Err(_) => {
                tx.rollback().await.unwrap();
                false
            }
        };
        assert!(
            !accepted,
            "pending gateway evidence cannot commit {assignment} before paired finalization"
        );
    }
    assert_eq!(
        f.accounting.finalization(&r).await.unwrap(),
        None,
        "rejected pending measurements must not finalize or change the receipt"
    );
}

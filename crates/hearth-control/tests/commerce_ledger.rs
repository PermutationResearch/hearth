//! Public PostgreSQL reservation behavior; no wallet or external payment calls.
use crate::common;

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use common::World;
use hearth_control::commerce::{
    AtomicAmount, CommerceLedger, FulfillmentState, NewAllowance, PaymentState, PurchaseQuote,
    SettlementEvidence,
};
use hearth_control::models::Models;
use hearth_control::service::{Control, NewMachine};
use hearth_control::threads::Threads;
use uuid::Uuid;

fn amount(units: &str) -> AtomicAmount {
    AtomicAmount::parse(units).unwrap()
}
fn expiry() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64
        + 300
}
fn quote(units: &str) -> PurchaseQuote {
    PurchaseQuote {
        protocol: "x402".into(),
        request_digest: "a".repeat(64),
        offer_digest: "b".repeat(64),
        network: "eip155:8453".into(),
        asset: "usdc-fixture".into(),
        recipient: "merchant-fixture".into(),
        amount: amount(units),
        expires_at: expiry(),
    }
}

struct Fixture {
    w: World,
    threads: Threads,
    ledger: CommerceLedger,
    thread: Uuid,
}
impl Fixture {
    async fn new() -> Self {
        let w = World::new().await;
        let machine = w
            .control
            .create_machine(
                &w.alice,
                "acme",
                &NewMachine {
                    name: "dev".into(),
                    image: "ubuntu".into(),
                    vcpus: 1,
                    mem_mib: 256,
                    disk_gib: None,
                    region: None,
                },
            )
            .await
            .unwrap();
        let client = w.db.connect().await;
        let thread = Uuid::new_v4();
        client.execute("INSERT INTO threads(id,team_id,machine_id,started_by,title,model,profile_digest,workdir) VALUES($1,$2,$3,$4,'Commerce fixture','fixture','fixture','/home/alice')", &[&thread,&w.team.id,&machine.id,&w.alice.user_id().unwrap()]).await.unwrap();
        client
            .execute(
                "INSERT INTO machine_grants(machine_id,user_id,role) VALUES($1,$2,'editor')",
                &[&machine.id, &w.bob_id],
            )
            .await
            .unwrap();
        let threads = Threads::new(
            w.db.pool.clone(),
            Models::default(),
            Duration::from_secs(30),
        );
        let ledger = CommerceLedger::new(w.db.pool.clone());
        Self {
            w,
            threads,
            ledger,
            thread,
        }
    }
    async fn allowance(&self, units: &str) -> Uuid {
        self.ledger
            .create_allowance(
                &self.w.control,
                &self.threads,
                &self.w.alice,
                NewAllowance {
                    thread: self.thread,
                    protocol: "x402".into(),
                    network: "eip155:8453".into(),
                    asset: "usdc-fixture".into(),
                    recipient: "merchant-fixture".into(),
                    limit: amount(units),
                    expires_at: expiry(),
                },
            )
            .await
            .unwrap()
    }
}

#[tokio::test]
async fn parallel_purchases_share_one_allowance_and_retry_does_not_authorize_again() {
    let f = Fixture::new().await;
    let allowance = f.allowance("100").await;
    let first = Uuid::new_v4();
    let second = Uuid::new_v4();
    let q = quote("60");
    let (a, b) = tokio::join!(
        f.ledger.reserve(
            &f.w.control,
            &f.threads,
            &f.w.alice,
            allowance,
            first,
            q.clone()
        ),
        f.ledger.reserve(
            &f.w.control,
            &f.threads,
            &f.w.alice,
            allowance,
            second,
            q.clone()
        )
    );
    assert_eq!(
        usize::from(a.is_ok()) + usize::from(b.is_ok()),
        1,
        "two 60-unit requests cannot fit in a 100-unit allowance"
    );
    let winner = a.or(b).unwrap();
    assert!(
        winner.permit.is_some(),
        "a new reservation yields its one permit"
    );
    let again = f
        .ledger
        .reserve(
            &f.w.control,
            &f.threads,
            &f.w.alice,
            allowance,
            winner.purchase.id,
            q.clone(),
        )
        .await
        .unwrap();
    assert!(
        again.permit.is_none(),
        "an idempotent request never creates a second authorization"
    );
    let mut changed = q;
    changed.amount = amount("1");
    assert!(
        f.ledger
            .reserve(
                &f.w.control,
                &f.threads,
                &f.w.alice,
                allowance,
                winner.purchase.id,
                changed
            )
            .await
            .is_err(),
        "purchase identity cannot be reused for another amount"
    );
    f.w.db.drop_db().await;
}

#[tokio::test]
async fn uncertain_payment_holds_exposure_and_settlement_releases_only_unused_cap_once() {
    let f = Fixture::new().await;
    let allowance = f.allowance("100").await;
    let id = Uuid::new_v4();
    let q = quote("60");
    f.ledger
        .reserve(
            &f.w.control,
            &f.threads,
            &f.w.alice,
            allowance,
            id,
            q.clone(),
        )
        .await
        .unwrap();
    f.ledger
        .submitted(&f.w.control, &f.threads, &f.w.alice, id)
        .await
        .unwrap();
    f.ledger
        .uncertain(&f.w.control, &f.threads, &f.w.alice, id)
        .await
        .unwrap();
    let retry = f
        .ledger
        .reserve(&f.w.control, &f.threads, &f.w.alice, allowance, id, q)
        .await
        .unwrap();
    assert!(retry.permit.is_none());
    assert_eq!(retry.purchase.payment, PaymentState::Uncertain);
    assert!(
        f.ledger
            .submitted(&f.w.control, &f.threads, &f.w.alice, id)
            .await
            .is_err(),
        "an uncertain operation cannot be submitted again"
    );
    assert!(
        f.ledger
            .reserve(
                &f.w.control,
                &f.threads,
                &f.w.alice,
                allowance,
                Uuid::new_v4(),
                quote("50")
            )
            .await
            .is_err(),
        "unknown spend remains reserved"
    );
    // A fixture attestation exercises persistence only, not chain verification.
    let evidence = SettlementEvidence {
        reference: "fixture-settlement-1".into(),
        amount: amount("40"),
    };
    f.ledger
        .settle(&f.w.control, &f.threads, &f.w.alice, id, evidence.clone())
        .await
        .unwrap();
    f.ledger
        .settle(&f.w.control, &f.threads, &f.w.alice, id, evidence)
        .await
        .unwrap();
    f.ledger
        .fulfill(
            &f.w.control,
            &f.threads,
            &f.w.alice,
            id,
            FulfillmentState::Failed,
        )
        .await
        .unwrap();
    let purchase = f
        .ledger
        .purchase(&f.w.control, &f.threads, &f.w.alice, id)
        .await
        .unwrap();
    assert_eq!(purchase.payment, PaymentState::Settled);
    assert_eq!(
        purchase.fulfillment,
        FulfillmentState::Failed,
        "paid is not a tool-success claim"
    );
    f.ledger
        .reserve(
            &f.w.control,
            &f.threads,
            &f.w.alice,
            allowance,
            Uuid::new_v4(),
            quote("60"),
        )
        .await
        .unwrap();
    assert!(
        f.ledger
            .reserve(
                &f.w.control,
                &f.threads,
                &f.w.alice,
                allowance,
                Uuid::new_v4(),
                quote("1")
            )
            .await
            .is_err(),
        "settled spend plus new exposure consumes the allowance"
    );
    f.w.db.drop_db().await;
}

#[tokio::test]
async fn revocation_denies_submission_and_another_editor_cannot_use_the_starters_allowance() {
    let f = Fixture::new().await;
    let allowance = f.allowance("100").await;
    let id = Uuid::new_v4();
    assert!(
        f.ledger
            .reserve(
                &f.w.control,
                &f.threads,
                &f.w.bob,
                allowance,
                id,
                quote("10")
            )
            .await
            .is_err(),
        "another machine editor is not the payer"
    );
    assert!(
        f.ledger
            .create_allowance(
                &f.w.control,
                &f.threads,
                &f.w.bob,
                NewAllowance {
                    thread: f.thread,
                    protocol: "x402".into(),
                    network: "eip155:8453".into(),
                    asset: "usdc-fixture".into(),
                    recipient: "merchant-fixture".into(),
                    limit: amount("100"),
                    expires_at: expiry()
                }
            )
            .await
            .is_err(),
        "another editor cannot authorize this thread's spending"
    );
    f.ledger
        .reserve(
            &f.w.control,
            &f.threads,
            &f.w.alice,
            allowance,
            id,
            quote("10"),
        )
        .await
        .unwrap();
    f.ledger
        .revoke(&f.w.control, &f.threads, &f.w.alice, allowance)
        .await
        .unwrap();
    assert!(
        f.ledger
            .submitted(&f.w.control, &f.threads, &f.w.alice, id)
            .await
            .is_err(),
        "revocation is rechecked before submission"
    );
    assert!(
        f.ledger
            .reserve(
                &f.w.control,
                &f.threads,
                &f.w.alice,
                allowance,
                Uuid::new_v4(),
                quote("10")
            )
            .await
            .is_err()
    );
    assert_eq!(
        f.ledger
            .purchase(&f.w.control, &f.threads, &f.w.alice, id)
            .await
            .unwrap()
            .payment,
        PaymentState::Reserved
    );
    f.w.db.drop_db().await;
}

#[tokio::test]
async fn recorded_terms_and_exposure_cannot_be_rewritten_and_evidence_is_not_reused() {
    let f = Fixture::new().await;
    let allowance = f.allowance("100").await;
    let first = Uuid::new_v4();
    let second = Uuid::new_v4();
    for id in [first, second] {
        f.ledger
            .reserve(
                &f.w.control,
                &f.threads,
                &f.w.alice,
                allowance,
                id,
                quote("10"),
            )
            .await
            .unwrap();
        f.ledger
            .submitted(&f.w.control, &f.threads, &f.w.alice, id)
            .await
            .unwrap();
    }
    let evidence = SettlementEvidence {
        reference: "fixture-shared-reference".into(),
        amount: amount("10"),
    };
    f.ledger
        .settle(
            &f.w.control,
            &f.threads,
            &f.w.alice,
            first,
            evidence.clone(),
        )
        .await
        .unwrap();
    assert!(
        f.ledger
            .settle(&f.w.control, &f.threads, &f.w.alice, second, evidence)
            .await
            .is_err(),
        "one external settlement cannot pay two purchases"
    );
    assert_eq!(
        f.ledger
            .purchase(&f.w.control, &f.threads, &f.w.alice, second)
            .await
            .unwrap()
            .payment,
        PaymentState::Submitted,
        "failed recording does not release exposure"
    );
    let client = f.w.db.connect().await;
    assert!(
        client
            .execute("UPDATE commerce_purchases SET quote=jsonb_set(quote,'{recipient}','\"changed-merchant\"')", &[])
            .await
            .is_err()
    );
    assert!(
        client
            .execute("UPDATE commerce_entries SET units=units+1", &[])
            .await
            .is_err()
    );
    assert!(
        client
            .execute("DELETE FROM commerce_events", &[])
            .await
            .is_err()
    );
    f.w.db.drop_db().await;
}

#[tokio::test]
async fn parallel_submission_admits_one_intent_only() {
    let f = Fixture::new().await;
    let allowance = f.allowance("100").await;
    let id = Uuid::new_v4();
    f.ledger
        .reserve(
            &f.w.control,
            &f.threads,
            &f.w.alice,
            allowance,
            id,
            quote("10"),
        )
        .await
        .unwrap();
    let (first, second) = tokio::time::timeout(Duration::from_secs(5), async {
        tokio::join!(
            f.ledger.submitted(&f.w.control, &f.threads, &f.w.alice, id),
            f.ledger.submitted(&f.w.control, &f.threads, &f.w.alice, id)
        )
    })
    .await
    .expect("concurrent submissions must finish");
    assert_eq!(
        usize::from(first.is_ok()) + usize::from(second.is_ok()),
        1,
        "only one caller may admit submission"
    );
    assert_eq!(
        f.ledger
            .purchase(&f.w.control, &f.threads, &f.w.alice, id)
            .await
            .unwrap()
            .payment,
        PaymentState::Submitted
    );
    f.w.db.drop_db().await;
}

async fn waiting_on(client: &deadpool_postgres::ClientWrapper, blocker: i32) -> i32 {
    tokio::time::timeout(Duration::from_secs(3),async {
        loop {
            let row = client.query_opt("SELECT pid FROM pg_stat_activity WHERE datname=current_database() AND wait_event_type='Lock' AND $1=ANY(pg_blocking_pids(pid)) LIMIT 1", &[&blocker]).await.unwrap();
            if let Some(row) = row { return row.get(0); }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }).await.expect("expected the concurrent operation to reach the database lock")
}

#[tokio::test]
async fn an_uncertainty_writer_waiting_for_settlement_cannot_regress_the_payment() {
    let f = Fixture::new().await;
    let allowance = f.allowance("100").await;
    let id = Uuid::new_v4();
    f.ledger
        .reserve(
            &f.w.control,
            &f.threads,
            &f.w.alice,
            allowance,
            id,
            quote("10"),
        )
        .await
        .unwrap();
    f.ledger
        .submitted(&f.w.control, &f.threads, &f.w.alice, id)
        .await
        .unwrap();
    let mut blocker = f.w.db.connect().await;
    let blocker_pid: i32 = blocker
        .query_one("SELECT pg_backend_pid()", &[])
        .await
        .unwrap()
        .get(0);
    let tx = blocker.transaction().await.unwrap();
    // Hold event publication while settlement owns the purchase lock. The
    // second public operation then waits behind that settlement transaction.
    tx.batch_execute("LOCK commerce_events IN SHARE MODE")
        .await
        .unwrap();
    let observer = f.w.db.connect().await;
    let settling = f.ledger.settle(
        &f.w.control,
        &f.threads,
        &f.w.alice,
        id,
        SettlementEvidence {
            reference: "fixture-concurrent-settlement".into(),
            amount: amount("10"),
        },
    );
    let overlapping = async {
        let settling_pid = waiting_on(&observer, blocker_pid).await;
        let marking_unknown = f.ledger.uncertain(&f.w.control, &f.threads, &f.w.alice, id);
        let release = async {
            waiting_on(&observer, settling_pid).await;
            tx.commit().await.unwrap();
        };
        let (result, ()) = tokio::join!(marking_unknown, release);
        result
    };
    let (settled, uncertain) = tokio::time::timeout(Duration::from_secs(8), async {
        tokio::join!(settling, overlapping)
    })
    .await
    .expect("joined settlement and uncertainty calls must finish");
    settled.unwrap();
    assert!(
        uncertain.is_err(),
        "the later writer must observe committed settlement after waiting"
    );
    assert_eq!(
        f.ledger
            .purchase(&f.w.control, &f.threads, &f.w.alice, id)
            .await
            .unwrap()
            .payment,
        PaymentState::Settled
    );
    f.w.db.drop_db().await;
}

#[tokio::test]
async fn commerce_operations_release_connections_before_authorizing_on_a_single_connection_pool() {
    let f = Fixture::new().await;
    let pool = hearth_control::db::pool(&f.w.db.url, 1).unwrap();
    let control = Control::new(pool.clone(), common::FakeRpc::new());
    let threads = Threads::new(pool.clone(), Models::default(), Duration::from_secs(30));
    let ledger = CommerceLedger::new(pool.clone());
    tokio::time::timeout(Duration::from_secs(5), async {
        let allowance = ledger
            .create_allowance(
                &control,
                &threads,
                &f.w.alice,
                NewAllowance {
                    thread: f.thread,
                    protocol: "x402".into(),
                    network: "eip155:8453".into(),
                    asset: "usdc-fixture".into(),
                    recipient: "merchant-fixture".into(),
                    limit: amount("100"),
                    expires_at: expiry(),
                },
            )
            .await?;
        let id = Uuid::new_v4();
        ledger
            .reserve(&control, &threads, &f.w.alice, allowance, id, quote("10"))
            .await?;
        ledger.purchase(&control, &threads, &f.w.alice, id).await?;
        ledger.submitted(&control, &threads, &f.w.alice, id).await?;
        ledger.uncertain(&control, &threads, &f.w.alice, id).await?;
        ledger
            .settle(
                &control,
                &threads,
                &f.w.alice,
                id,
                SettlementEvidence {
                    reference: "fixture-small-pool".into(),
                    amount: amount("10"),
                },
            )
            .await?;
        ledger
            .fulfill(
                &control,
                &threads,
                &f.w.alice,
                id,
                FulfillmentState::Succeeded,
            )
            .await?;
        ledger
            .revoke(&control, &threads, &f.w.alice, allowance)
            .await?;
        Ok::<(), hearth_control::Error>(())
    })
    .await
    .expect("commerce must not hold a pool connection while requesting another")
    .unwrap();
    pool.close();
    f.w.db.drop_db().await;
}

#[tokio::test]
async fn revoked_machine_access_stops_spending_but_does_not_prevent_system_settlement_accounting() {
    let f = Fixture::new().await;
    let allowance = f.allowance("100").await;
    let submitted = Uuid::new_v4();
    let unsubmitted = Uuid::new_v4();
    f.ledger
        .reserve(
            &f.w.control,
            &f.threads,
            &f.w.alice,
            allowance,
            submitted,
            quote("60"),
        )
        .await
        .unwrap();
    f.ledger
        .reserve(
            &f.w.control,
            &f.threads,
            &f.w.alice,
            allowance,
            unsubmitted,
            quote("10"),
        )
        .await
        .unwrap();
    f.ledger
        .submitted(&f.w.control, &f.threads, &f.w.alice, submitted)
        .await
        .unwrap();
    f.w.control
        .revoke(&f.w.alice, "acme", "dev", f.w.alice.user_id().unwrap())
        .await
        .unwrap();
    assert!(
        f.ledger
            .reserve(
                &f.w.control,
                &f.threads,
                &f.w.alice,
                allowance,
                Uuid::new_v4(),
                quote("1")
            )
            .await
            .is_err(),
        "revoked machine access cannot admit new spending"
    );
    let evidence = SettlementEvidence {
        reference: "fixture-observed-after-revocation".into(),
        amount: amount("40"),
    };
    assert!(
        f.ledger
            .settle(
                &f.w.control,
                &f.threads,
                &f.w.alice,
                submitted,
                evidence.clone()
            )
            .await
            .is_err(),
        "the revoked person cannot steer settlement operations"
    );
    // This fixture attestation represents already verified external evidence;
    // the ledger does not verify the receipt or transfer any funds itself.
    f.ledger
        .reconcile_settlement(submitted, evidence.clone())
        .await
        .unwrap();
    f.ledger
        .reconcile_settlement(submitted, evidence)
        .await
        .unwrap();
    assert!(
        f.ledger
            .reconcile_settlement(
                unsubmitted,
                SettlementEvidence {
                    reference: "fixture-not-submitted".into(),
                    amount: amount("1")
                }
            )
            .await
            .is_err(),
        "internal accounting cannot authorize an unsubmitted operation"
    );
    let client = f.w.db.connect().await;
    let event = client.query_one("SELECT payment_state,fulfillment_state FROM commerce_events WHERE purchase_id=$1 ORDER BY id DESC LIMIT 1", &[&submitted]).await.unwrap();
    assert_eq!(event.get::<_, String>(0), "settled");
    assert_eq!(
        event.get::<_, String>(1),
        "not_started",
        "accounting does not mark tool fulfillment successful"
    );
    let release = client.query_one("SELECT count(*),coalesce(sum(units),0)::bigint FROM commerce_entries WHERE purchase_id=$1 AND kind='release'", &[&submitted]).await.unwrap();
    assert_eq!(
        (release.get::<_, i64>(0), release.get::<_, i64>(1)),
        (1, 20),
        "only the unused cap is released, once"
    );
    let audit = client.query_one("SELECT count(*) FROM audit_events WHERE action='commerce.purchase.reconcile' AND actor_kind='system' AND actor_user_id IS NULL AND detail->>'purchase'=$1", &[&submitted.to_string()]).await.unwrap();
    assert_eq!(
        audit.get::<_, i64>(0),
        1,
        "one system reconciliation audit identifies the observed settlement"
    );
    f.w.db.drop_db().await;
}

#[tokio::test]
async fn deleting_a_machine_preserves_its_commerce_history_and_settlement_accounting() {
    let f = Fixture::new().await;
    let machine = f
        .threads
        .show(&f.w.control, &f.w.alice, f.thread)
        .await
        .unwrap()
        .machine_id;
    let allowance = f.allowance("100").await;
    let id = Uuid::new_v4();
    f.ledger
        .reserve(
            &f.w.control,
            &f.threads,
            &f.w.alice,
            allowance,
            id,
            quote("60"),
        )
        .await
        .unwrap();
    f.ledger
        .submitted(&f.w.control, &f.threads, &f.w.alice, id)
        .await
        .unwrap();
    let deleted = f.w.control.delete_machine(&f.w.alice, "acme", "dev").await;
    assert!(
        deleted.is_ok(),
        "historical commerce cannot block machine deletion after its guest is removed: {deleted:?}"
    );
    assert!(
        f.ledger
            .reserve(
                &f.w.control,
                &f.threads,
                &f.w.alice,
                allowance,
                Uuid::new_v4(),
                quote("1")
            )
            .await
            .is_err(),
        "a deleted machine cannot admit another purchase"
    );
    f.ledger
        .reconcile_settlement(
            id,
            SettlementEvidence {
                reference: "fixture-after-machine-delete".into(),
                amount: amount("40"),
            },
        )
        .await
        .unwrap();
    let client = f.w.db.connect().await;
    let row = client.query_one("SELECT machine_id,(SELECT count(*) FROM machines WHERE id=$2) FROM commerce_allowances WHERE id=$1", &[&allowance,&machine]).await.unwrap();
    assert_eq!(
        row.get::<_, Uuid>(0),
        machine,
        "historical machine identity survives deletion"
    );
    assert_eq!(
        row.get::<_, i64>(1),
        0,
        "the control-plane machine really was deleted"
    );
    let state = client.query_one("SELECT payment_state FROM commerce_events WHERE purchase_id=$1 ORDER BY id DESC LIMIT 1", &[&id]).await.unwrap();
    assert_eq!(
        state.get::<_, String>(0),
        "settled",
        "already submitted payments remain reconcilable"
    );
    let spent = client
        .query_one(
            "SELECT units FROM commerce_entries WHERE purchase_id=$1 AND kind='spend'",
            &[&id],
        )
        .await
        .unwrap();
    assert_eq!(
        spent.get::<_, i64>(0),
        40,
        "payment accounting is retained after machine deletion"
    );
    f.w.db.drop_db().await;
}

#[tokio::test]
async fn restricted_serving_role_runs_commerce_lifecycle_without_direct_purchase_write_access() {
    let f = Fixture::new().await;
    let pool = hearth_control::db::pool_as(&f.w.db.url, 8, Some(hearth_control::db::RUNTIME_ROLE))
        .unwrap();
    let control = Control::new(pool.clone(), common::FakeRpc::new());
    let threads = Threads::new(pool.clone(), Models::default(), Duration::from_secs(30));
    let ledger = CommerceLedger::new(pool.clone());
    let allowance = ledger
        .create_allowance(
            &control,
            &threads,
            &f.w.alice,
            NewAllowance {
                thread: f.thread,
                protocol: "x402".into(),
                network: "eip155:8453".into(),
                asset: "usdc-fixture".into(),
                recipient: "merchant-fixture".into(),
                limit: amount("100"),
                expires_at: expiry(),
            },
        )
        .await
        .expect("hearth_app must exist and support the configured commerce lifecycle");
    let id = Uuid::new_v4();
    ledger
        .reserve(&control, &threads, &f.w.alice, allowance, id, quote("10"))
        .await
        .unwrap();
    ledger
        .submitted(&control, &threads, &f.w.alice, id)
        .await
        .unwrap();
    ledger
        .settle(
            &control,
            &threads,
            &f.w.alice,
            id,
            SettlementEvidence {
                reference: "fixture-restricted-role".into(),
                amount: amount("10"),
            },
        )
        .await
        .unwrap();
    ledger
        .fulfill(
            &control,
            &threads,
            &f.w.alice,
            id,
            FulfillmentState::Succeeded,
        )
        .await
        .unwrap();
    let purchase = ledger
        .purchase(&control, &threads, &f.w.alice, id)
        .await
        .unwrap();
    assert_eq!(purchase.payment, PaymentState::Settled);
    assert_eq!(purchase.fulfillment, FulfillmentState::Succeeded);
    {
        let client = pool.get().await.unwrap();
        for statement in [
            "UPDATE commerce_purchases SET amount_units=amount_units WHERE id=$1",
            "DELETE FROM commerce_purchases WHERE id=$1",
        ] {
            let error = client
                .execute(statement, &[&id])
                .await
                .expect_err("append-only purchase rows are not directly writable by hearth_app");
            assert_eq!(
                error.code(),
                Some(&tokio_postgres::error::SqlState::INSUFFICIENT_PRIVILEGE),
                "{statement}: {error}"
            );
        }
    }
    pool.close();
    f.w.db.drop_db().await;
}

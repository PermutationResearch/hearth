//! Durable allowances and purchase exposure; no signing or external execution.

use deadpool_postgres::Pool;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio_postgres::Row;
use uuid::Uuid;

use super::{AtomicAmount, ExecutionPermit, PurchaseQuote, SpendPolicy, authorize};
use crate::audit::{self, Event, Outcome};
use crate::authz::Action;
use crate::db::GenericClient;
use crate::hostrpc::HostRpc;
use crate::principal::Principal;
use crate::service::Control;
use crate::threads::{Thread, Threads};
use crate::{Error, Result};

/// Exact per-task payment scope accepted by the thread's initiating person.
#[derive(Clone, Debug)]
pub struct NewAllowance {
    pub thread: Uuid,
    pub protocol: String,
    pub network: String,
    pub asset: String,
    pub recipient: String,
    pub limit: AtomicAmount,
    pub expires_at: i64,
}

/// Recorded payment progress, distinct from fulfillment of the tool request.
#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum PaymentState {
    Reserved,
    Cancelled,
    Submitted,
    Uncertain,
    Settled,
}

/// Recorded tool fulfillment, which neither proves nor reverses payment.
#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum FulfillmentState {
    NotStarted,
    Succeeded,
    Failed,
    Uncertain,
}

/// A purchase's immutable identity and latest independently observed outcomes.
#[derive(Clone, Debug, Serialize)]
pub struct Purchase {
    pub id: Uuid,
    pub allowance_id: Uuid,
    pub person_id: Uuid,
    pub thread_id: Uuid,
    pub quote: PurchaseQuote,
    pub payment: PaymentState,
    pub fulfillment: FulfillmentState,
}

/// Only a newly reserved purchase can yield a permit; retries return its record.
#[derive(Clone, Debug)]
pub struct PurchaseReservation {
    pub purchase: Purchase,
    pub permit: Option<ExecutionPermit>,
}

/// An internal caller's externally verified settlement reference and actual amount.
///
/// Constructing this value does not verify a chain transaction or vendor receipt.
/// No public money endpoint exposes settlement recording.
#[derive(Clone, Debug)]
pub struct SettlementEvidence {
    pub reference: String,
    pub amount: AtomicAmount,
}

/// PostgreSQL commerce operations; financial execution is deliberately separate.
#[derive(Clone)]
pub struct CommerceLedger {
    pool: Pool,
}

pub(super) async fn context<R: HostRpc>(
    control: &Control<R>,
    threads: &Threads,
    who: &Principal,
    id: Uuid,
) -> Result<Thread> {
    let thread = threads.show(control, who, id).await?;
    control
        .require_on(
            who,
            Action::MessageThread,
            thread.team_id,
            thread.machine_id,
        )
        .await?;
    if who.user_id() != Some(thread.started_by) {
        return Err(Error::Denied(
            "only the thread starter may authorize its purchases".into(),
        ));
    }
    Ok(thread)
}

pub(super) async fn now(client: &impl GenericClient) -> Result<i64> {
    Ok(client
        .query_one(
            "SELECT floor(extract(epoch FROM clock_timestamp()))::bigint",
            &[],
        )
        .await?
        .get(0))
}

pub(super) async fn append(
    client: &impl GenericClient,
    id: Uuid,
    payment: PaymentState,
    fulfillment: FulfillmentState,
    reference: Option<&str>,
) -> Result<()> {
    let payment = serde_json::to_value(payment)?;
    let fulfillment = serde_json::to_value(fulfillment)?;
    client.execute("INSERT INTO commerce_events(purchase_id,payment_state,fulfillment_state,evidence_reference) VALUES($1,$2,$3,$4)", &[&id,&payment.as_str().unwrap_or_default(),&fulfillment.as_str().unwrap_or_default(),&reference]).await?;
    Ok(())
}

pub(super) async fn record(
    client: &impl GenericClient,
    who: &Principal,
    thread: &Thread,
    action: &str,
    detail: Value,
) -> Result<()> {
    audit::record(
        client,
        Event {
            actor: who,
            action,
            outcome: Outcome::Ok,
            team: Some(thread.team_id),
            machine: Some(thread.machine_id),
            host: None,
            detail,
        },
    )
    .await
}

fn decode(row: Row) -> Result<Purchase> {
    Ok(Purchase {
        id: row.get("id"),
        allowance_id: row.get("allowance_id"),
        person_id: row.get("person_id"),
        thread_id: row.get("thread_id"),
        quote: serde_json::from_value(row.get("quote"))?,
        payment: serde_json::from_value(Value::String(row.get("payment_state")))?,
        fulfillment: serde_json::from_value(Value::String(row.get("fulfillment_state")))?,
    })
}

pub(super) async fn find(
    client: &impl GenericClient,
    id: Uuid,
    person: Uuid,
    lock: bool,
) -> Result<Option<Purchase>> {
    if lock
        && client
            .query_opt(
                "SELECT id FROM commerce_purchase_lock($1,$2)",
                &[&id, &person],
            )
            .await?
            .is_none()
    {
        return Ok(None);
    }
    // A separate statement after acquiring the lock sees events committed by
    // the previous holder, rather than the snapshot from before the wait.
    client.query_opt("SELECT p.id,p.allowance_id,p.person_id,p.thread_id,p.quote,e.payment_state,e.fulfillment_state FROM commerce_purchases p
        JOIN LATERAL (SELECT payment_state,fulfillment_state FROM commerce_events WHERE purchase_id=p.id ORDER BY id DESC LIMIT 1) e ON true
        WHERE p.id=$1 AND p.person_id=$2", &[&id,&person]).await?.map(decode).transpose()
}

pub(super) async fn record_settlement(
    client: &impl GenericClient,
    purchase: &Purchase,
    evidence: &SettlementEvidence,
) -> Result<bool> {
    let id = purchase.id;
    if evidence.reference.is_empty()
        || evidence.reference.len() > 500
        || evidence.amount > purchase.quote.amount
    {
        return Err(Error::Invalid(
            "settlement evidence exceeds the approved purchase".into(),
        ));
    }
    if let Some(row) = client
        .query_opt(
            "SELECT evidence_reference,amount_units FROM commerce_settlements WHERE purchase_id=$1",
            &[&id],
        )
        .await?
    {
        if row.get::<_, String>(0) != evidence.reference
            || row.get::<_, i64>(1) != evidence.amount.units()
        {
            return Err(Error::Conflict(
                "settlement was already recorded with other evidence".into(),
            ));
        }
        return Ok(false);
    }
    if !matches!(
        purchase.payment,
        PaymentState::Submitted | PaymentState::Uncertain
    ) {
        return Err(Error::Conflict(
            "only a submitted purchase can settle".into(),
        ));
    }
    client.execute("INSERT INTO commerce_settlements(purchase_id,network,evidence_reference,amount_units) VALUES($1,$2,$3,$4)", &[&id,&purchase.quote.network,&evidence.reference,&evidence.amount.units()]).await?;
    client.execute("INSERT INTO commerce_entries(purchase_id,kind,units) VALUES($1,'spend',$2),($1,'release',$3)", &[&id,&evidence.amount.units(),&(purchase.quote.amount.units()-evidence.amount.units())]).await?;
    append(
        client,
        id,
        PaymentState::Settled,
        purchase.fulfillment,
        Some(&evidence.reference),
    )
    .await?;
    Ok(true)
}

impl CommerceLedger {
    /// Bind the ledger to the control plane's configured database.
    pub fn new(pool: Pool) -> Self {
        Self { pool }
    }

    /// Create an immutable allowance for the initiating person and exact asset scope.
    pub async fn create_allowance<R: HostRpc>(
        &self,
        control: &Control<R>,
        threads: &Threads,
        who: &Principal,
        spec: NewAllowance,
    ) -> Result<Uuid> {
        let thread = context(control, threads, who, spec.thread).await?;
        let mut client = self.pool.get().await?;
        let tx = client.transaction().await?;
        if !matches!(spec.protocol.as_str(), "x402" | "mpp")
            || spec.limit.units() == 0
            || spec.expires_at <= now(&tx).await?
            || [&spec.network, &spec.asset, &spec.recipient]
                .iter()
                .any(|value| value.is_empty() || value.len() > 200)
        {
            return Err(Error::Invalid(
                "invalid commerce allowance scope or expiry".into(),
            ));
        }
        let id = Uuid::new_v4();
        tx.execute("INSERT INTO commerce_allowances(id,person_id,thread_id,team_id,machine_id,protocol,network,asset,recipient,limit_units,expires_at)
            VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11)", &[&id,&thread.started_by,&thread.id,&thread.team_id,&thread.machine_id,&spec.protocol,&spec.network,&spec.asset,&spec.recipient,&spec.limit.units(),&spec.expires_at]).await?;
        record(
            &tx,
            who,
            &thread,
            "commerce.allowance.create",
            json!({"allowance":id,"thread":thread.id}),
        )
        .await?;
        tx.commit().await?;
        Ok(id)
    }

    /// Reserve exact exposure once; an existing purchase never issues another permit.
    pub async fn reserve<R: HostRpc>(
        &self,
        control: &Control<R>,
        threads: &Threads,
        who: &Principal,
        allowance: Uuid,
        id: Uuid,
        quote: PurchaseQuote,
    ) -> Result<PurchaseReservation> {
        let person = who
            .user_id()
            .ok_or_else(|| Error::Denied("purchases belong to a person".into()))?;
        let thread_id = {
            let client = self.pool.get().await?;
            client
                .query_opt(
                    "SELECT thread_id FROM commerce_allowances WHERE id=$1 AND person_id=$2",
                    &[&allowance, &person],
                )
                .await?
                .ok_or_else(|| Error::Denied("no commerce allowance for this person".into()))?
                .get(0)
        };
        let thread = context(control, threads, who, thread_id).await?;
        let mut client = self.pool.get().await?;
        let tx = client.transaction().await?;
        let row = tx
            .query_opt(
                "SELECT limit_units,protocol,network,asset,recipient,expires_at,revoked_at FROM commerce_allowances WHERE id=$1 AND person_id=$2 FOR UPDATE",
                &[&allowance, &person],
            )
            .await?
            .ok_or_else(|| Error::Denied("no commerce allowance for this person".into()))?;
        if let Some(existing) = find(&tx, id, person, false).await? {
            if existing.allowance_id != allowance || existing.quote != quote {
                return Err(Error::Conflict(
                    "purchase identity was reused with different terms".into(),
                ));
            }
            return Ok(PurchaseReservation {
                purchase: existing,
                permit: None,
            });
        }
        let used:i64 = tx.query_one("SELECT coalesce(sum(CASE WHEN e.kind='reserve' THEN e.units WHEN e.kind='release' THEN -e.units ELSE 0 END),0)::bigint
            FROM commerce_entries e JOIN commerce_purchases p ON p.id=e.purchase_id WHERE p.allowance_id=$1", &[&allowance]).await?.get(0);
        let limit: i64 = row.get("limit_units");
        let available = limit
            .checked_sub(used)
            .filter(|available| *available >= 0)
            .ok_or_else(|| Error::Internal("commerce exposure exceeds allowance".into()))?;
        let policy = SpendPolicy {
            payer: person,
            thread: thread.id,
            protocol: row.get("protocol"),
            network: row.get("network"),
            asset: row.get("asset"),
            recipient: row.get("recipient"),
            available: AtomicAmount::parse(&available.to_string())?,
            expires_at: row.get("expires_at"),
            revoked: row
                .get::<_, Option<std::time::SystemTime>>("revoked_at")
                .is_some(),
        };
        let permit = authorize(&policy, person, thread.id, &quote, id, now(&tx).await?)?;
        tx.execute("INSERT INTO commerce_purchases(id,allowance_id,person_id,thread_id,quote,amount_units) VALUES($1,$2,$3,$4,$5,$6)", &[&id,&allowance,&person,&thread.id,&serde_json::to_value(&quote)?,&quote.amount.units()]).await?;
        tx.execute(
            "INSERT INTO commerce_entries(purchase_id,kind,units) VALUES($1,'reserve',$2)",
            &[&id, &quote.amount.units()],
        )
        .await?;
        append(
            &tx,
            id,
            PaymentState::Reserved,
            FulfillmentState::NotStarted,
            None,
        )
        .await?;
        record(
            &tx,
            who,
            &thread,
            "commerce.purchase.reserve",
            json!({"purchase":id,"allowance":allowance}),
        )
        .await?;
        tx.commit().await?;
        Ok(PurchaseReservation {
            purchase: Purchase {
                id,
                allowance_id: allowance,
                person_id: person,
                thread_id: thread.id,
                quote,
                payment: PaymentState::Reserved,
                fulfillment: FulfillmentState::NotStarted,
            },
            permit: Some(permit),
        })
    }

    /// Read an authorized purchase without repeating or authorizing its external effect.
    pub async fn purchase<R: HostRpc>(
        &self,
        control: &Control<R>,
        threads: &Threads,
        who: &Principal,
        id: Uuid,
    ) -> Result<Purchase> {
        Ok(self.purchase_context(control, threads, who, id).await?.0)
    }

    async fn purchase_context<R: HostRpc>(
        &self,
        control: &Control<R>,
        threads: &Threads,
        who: &Principal,
        id: Uuid,
    ) -> Result<(Purchase, Thread)> {
        let person = who
            .user_id()
            .ok_or_else(|| Error::Denied("purchases belong to a person".into()))?;
        let purchase = {
            let client = self.pool.get().await?;
            find(&*client, id, person, false)
                .await?
                .ok_or_else(|| Error::NotFound("no purchase".into()))?
        };
        let thread = context(control, threads, who, purchase.thread_id).await?;
        Ok((purchase, thread))
    }

    /// Stop future reservations; exposure from previous authorizations remains recorded.
    pub async fn revoke<R: HostRpc>(
        &self,
        control: &Control<R>,
        threads: &Threads,
        who: &Principal,
        id: Uuid,
    ) -> Result<()> {
        let person = who
            .user_id()
            .ok_or_else(|| Error::Denied("allowances belong to a person".into()))?;
        let thread_id = {
            let client = self.pool.get().await?;
            client
                .query_opt(
                    "SELECT thread_id FROM commerce_allowances WHERE id=$1 AND person_id=$2",
                    &[&id, &person],
                )
                .await?
                .ok_or_else(|| Error::NotFound("no allowance".into()))?
                .get(0)
        };
        let thread = context(control, threads, who, thread_id).await?;
        let mut client = self.pool.get().await?;
        let tx = client.transaction().await?;
        let row = tx.query_opt("SELECT thread_id,revoked_at FROM commerce_allowances WHERE id=$1 AND person_id=$2 FOR UPDATE", &[&id,&person]).await?
            .ok_or_else(|| Error::NotFound("no allowance".into()))?;
        if row.get::<_, Option<std::time::SystemTime>>(1).is_none() {
            tx.execute(
                "UPDATE commerce_allowances SET revoked_at=clock_timestamp() WHERE id=$1",
                &[&id],
            )
            .await?;
            record(
                &tx,
                who,
                &thread,
                "commerce.allowance.revoke",
                json!({"allowance":id}),
            )
            .await?;
        }
        tx.commit().await?;
        Ok(())
    }

    /// Record durable submission intent before any helper can issue a payment payload.
    pub async fn submitted<R: HostRpc>(
        &self,
        control: &Control<R>,
        threads: &Threads,
        who: &Principal,
        id: Uuid,
    ) -> Result<()> {
        let (purchase, thread) = self.purchase_context(control, threads, who, id).await?;
        let mut client = self.pool.get().await?;
        let tx = client.transaction().await?;
        let row = tx
            .query_one(
                "SELECT protocol,network,asset,recipient,expires_at,revoked_at FROM commerce_allowances WHERE id=$1 FOR UPDATE",
                &[&purchase.allowance_id],
            )
            .await?;
        let purchase = find(&tx, id, purchase.person_id, true)
            .await?
            .ok_or_else(|| Error::NotFound("no purchase".into()))?;
        if purchase.payment != PaymentState::Reserved {
            return Err(Error::Conflict(
                "purchase submission cannot be repeated".into(),
            ));
        }
        let policy = SpendPolicy {
            payer: purchase.person_id,
            thread: purchase.thread_id,
            protocol: row.get("protocol"),
            network: row.get("network"),
            asset: row.get("asset"),
            recipient: row.get("recipient"),
            available: purchase.quote.amount,
            expires_at: row.get("expires_at"),
            revoked: row
                .get::<_, Option<std::time::SystemTime>>("revoked_at")
                .is_some(),
        };
        authorize(
            &policy,
            purchase.person_id,
            purchase.thread_id,
            &purchase.quote,
            id,
            now(&tx).await?,
        )?;
        append(&tx, id, PaymentState::Submitted, purchase.fulfillment, None).await?;
        record(
            &tx,
            who,
            &thread,
            "commerce.purchase.submitted",
            json!({"purchase":id}),
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }

    /// Retain exposure when a submitted operation's external outcome is unknown.
    pub async fn uncertain<R: HostRpc>(
        &self,
        control: &Control<R>,
        threads: &Threads,
        who: &Principal,
        id: Uuid,
    ) -> Result<()> {
        let (purchase, thread) = self.purchase_context(control, threads, who, id).await?;
        let mut client = self.pool.get().await?;
        let tx = client.transaction().await?;
        let purchase = find(&tx, id, purchase.person_id, true)
            .await?
            .ok_or_else(|| Error::NotFound("no purchase".into()))?;
        if purchase.payment == PaymentState::Uncertain {
            return Ok(());
        }
        if purchase.payment != PaymentState::Submitted {
            return Err(Error::Conflict(
                "only submitted payments can become uncertain".into(),
            ));
        }
        append(&tx, id, PaymentState::Uncertain, purchase.fulfillment, None).await?;
        record(
            &tx,
            who,
            &thread,
            "commerce.purchase.uncertain",
            json!({"purchase":id}),
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }

    /// Apply externally verified evidence once and release only the unused cap.
    ///
    /// This records evidence supplied by a trusted future broker; it does not verify it.
    pub async fn settle<R: HostRpc>(
        &self,
        control: &Control<R>,
        threads: &Threads,
        who: &Principal,
        id: Uuid,
        evidence: SettlementEvidence,
    ) -> Result<()> {
        let (purchase, thread) = self.purchase_context(control, threads, who, id).await?;
        let mut client = self.pool.get().await?;
        let tx = client.transaction().await?;
        let purchase = find(&tx, id, purchase.person_id, true)
            .await?
            .ok_or_else(|| Error::NotFound("no purchase".into()))?;
        if record_settlement(&tx, &purchase, &evidence).await? {
            record(
                &tx,
                who,
                &thread,
                "commerce.purchase.settle",
                json!({"purchase":id,"amount":evidence.amount}),
            )
            .await?;
        }
        tx.commit().await?;
        Ok(())
    }

    /// Reconcile already submitted exposure using evidence verified by the gateway.
    ///
    /// This internal integration seam neither verifies cryptographic evidence nor
    /// grants spend, signing, submission, or tool authority. It stays usable after
    /// the initiating person's access is revoked and audits the system actor.
    pub async fn reconcile_settlement(&self, id: Uuid, evidence: SettlementEvidence) -> Result<()> {
        let mut client = self.pool.get().await?;
        let tx = client.transaction().await?;
        let person: Uuid = tx
            .query_opt(
                "SELECT person_id FROM commerce_purchases WHERE id=$1",
                &[&id],
            )
            .await?
            .ok_or_else(|| Error::NotFound("no purchase".into()))?
            .get(0);
        let purchase = find(&tx, id, person, true)
            .await?
            .ok_or_else(|| Error::NotFound("no purchase".into()))?;
        if record_settlement(&tx, &purchase, &evidence).await? {
            let scope = tx
                .query_one(
                    "SELECT team_id,machine_id FROM commerce_allowances WHERE id=$1",
                    &[&purchase.allowance_id],
                )
                .await?;
            audit::record(
                &tx,
                Event {
                    actor: &Principal::System,
                    action: "commerce.purchase.reconcile",
                    outcome: Outcome::Ok,
                    team: Some(scope.get(0)),
                    machine: Some(scope.get(1)),
                    host: None,
                    detail: json!({"purchase":id,"amount":evidence.amount}),
                },
            )
            .await?;
        }
        tx.commit().await?;
        Ok(())
    }

    /// Record the tool outcome independently of whether payment has settled.
    pub async fn fulfill<R: HostRpc>(
        &self,
        control: &Control<R>,
        threads: &Threads,
        who: &Principal,
        id: Uuid,
        outcome: FulfillmentState,
    ) -> Result<()> {
        let (purchase, thread) = self.purchase_context(control, threads, who, id).await?;
        let mut client = self.pool.get().await?;
        let tx = client.transaction().await?;
        let purchase = find(&tx, id, purchase.person_id, true)
            .await?
            .ok_or_else(|| Error::NotFound("no purchase".into()))?;
        if purchase.fulfillment == outcome {
            return Ok(());
        }
        if outcome == FulfillmentState::NotStarted
            || matches!(
                purchase.fulfillment,
                FulfillmentState::Succeeded | FulfillmentState::Failed
            )
        {
            return Err(Error::Conflict(
                "terminal purchase fulfillment cannot be rewritten".into(),
            ));
        }
        append(&tx, id, purchase.payment, outcome, None).await?;
        record(
            &tx,
            who,
            &thread,
            "commerce.purchase.fulfillment",
            json!({"purchase":id,"outcome":outcome}),
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }
}

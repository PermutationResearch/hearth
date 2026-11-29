//! Transaction-level ledger operations used by the broker's durable claims.
use super::store::{append, find, now, record, record_settlement};
use super::{
    AtomicAmount, FulfillmentState, PaymentState, PurchaseQuote, SettlementEvidence, SpendPolicy,
    authorize,
};
use crate::db::GenericClient;
use crate::principal::Principal;
use crate::threads::Thread;
use crate::{Error, Result};
use serde_json::json;
use uuid::Uuid;

pub(super) async fn reserve(
    client: &impl GenericClient,
    who: &Principal,
    thread: &Thread,
    id: Uuid,
    quote: &PurchaseQuote,
) -> Result<()> {
    let person = thread.started_by;
    let policy = SpendPolicy {
        payer: person,
        thread: thread.id,
        protocol: quote.protocol.clone(),
        network: quote.network.clone(),
        asset: quote.asset.clone(),
        recipient: quote.recipient.clone(),
        available: quote.amount,
        expires_at: quote.expires_at,
        revoked: false,
    };
    authorize(&policy, person, thread.id, quote, id, now(client).await?)?;
    client.execute("INSERT INTO commerce_allowances(id,person_id,thread_id,team_id,machine_id,protocol,network,asset,recipient,limit_units,expires_at) VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11)", &[&id,&person,&thread.id,&thread.team_id,&thread.machine_id,&quote.protocol,&quote.network,&quote.asset,&quote.recipient,&quote.amount.units(),&quote.expires_at]).await?;
    client.execute("INSERT INTO commerce_purchases(id,allowance_id,person_id,thread_id,quote,amount_units) VALUES($1,$1,$2,$3,$4,$5)", &[&id,&person,&thread.id,&serde_json::to_value(quote)?,&quote.amount.units()]).await?;
    client
        .execute(
            "INSERT INTO commerce_entries(purchase_id,kind,units) VALUES($1,'reserve',$2)",
            &[&id, &quote.amount.units()],
        )
        .await?;
    append(
        client,
        id,
        PaymentState::Reserved,
        FulfillmentState::NotStarted,
        None,
    )
    .await?;
    record(
        client,
        who,
        thread,
        "commerce.purchase.reserve",
        json!({"purchase":id,"allowance":id,"amount":quote.amount}),
    )
    .await
}
pub(super) async fn submit(
    client: &impl GenericClient,
    who: &Principal,
    thread: &Thread,
    id: Uuid,
) -> Result<()> {
    let row = client
        .query_one(
            "SELECT protocol,network,asset,recipient,expires_at,revoked_at FROM commerce_allowances WHERE id=$1 FOR UPDATE",
            &[&id],
        )
        .await?;
    let purchase = find(client, id, thread.started_by, true)
        .await?
        .ok_or_else(|| Error::NotFound("no purchase".into()))?;
    if purchase.payment != PaymentState::Reserved {
        return Err(Error::Conflict(
            "purchase submission cannot be repeated".into(),
        ));
    }
    let policy = SpendPolicy {
        payer: purchase.person_id,
        thread: thread.id,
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
        thread.id,
        &purchase.quote,
        id,
        now(client).await?,
    )?;
    append(
        client,
        id,
        PaymentState::Submitted,
        purchase.fulfillment,
        None,
    )
    .await?;
    record(
        client,
        who,
        thread,
        "commerce.purchase.submitted",
        json!({"purchase":id}),
    )
    .await
}
pub(super) async fn cancel(
    client: &impl GenericClient,
    who: &Principal,
    thread: &Thread,
    id: Uuid,
) -> Result<()> {
    client
        .query_one(
            "SELECT id FROM commerce_allowances WHERE id=$1 FOR UPDATE",
            &[&id],
        )
        .await?;
    let purchase = find(client, id, thread.started_by, true)
        .await?
        .ok_or_else(|| Error::NotFound("no purchase".into()))?;
    if purchase.payment != PaymentState::Reserved {
        return Err(Error::Conflict(
            "only unsubmitted exposure can be released".into(),
        ));
    }
    client.execute("UPDATE commerce_allowances SET revoked_at=clock_timestamp() WHERE id=$1 AND revoked_at IS NULL",&[&id]).await?;
    client
        .execute(
            "INSERT INTO commerce_entries(purchase_id,kind,units) VALUES($1,'release',$2)",
            &[&id, &purchase.quote.amount.units()],
        )
        .await?;
    append(
        client,
        id,
        PaymentState::Cancelled,
        purchase.fulfillment,
        None,
    )
    .await?;
    record(
        client,
        who,
        thread,
        "commerce.purchase.cancelled",
        json!({"purchase":id}),
    )
    .await
}
pub(super) async fn uncertain(
    client: &impl GenericClient,
    thread: &Thread,
    id: Uuid,
) -> Result<()> {
    let purchase = find(client, id, thread.started_by, true)
        .await?
        .ok_or_else(|| Error::NotFound("no purchase".into()))?;
    if purchase.payment == PaymentState::Submitted {
        append(
            client,
            id,
            PaymentState::Uncertain,
            purchase.fulfillment,
            None,
        )
        .await?;
        record(
            client,
            &Principal::System,
            thread,
            "commerce.purchase.uncertain",
            json!({"purchase":id}),
        )
        .await?;
    } else if purchase.payment == PaymentState::Settled
        && purchase.fulfillment == FulfillmentState::NotStarted
    {
        append(
            client,
            id,
            purchase.payment,
            FulfillmentState::Uncertain,
            None,
        )
        .await?;
    }
    Ok(())
}
pub(super) async fn settle(
    client: &impl GenericClient,
    thread: &Thread,
    id: Uuid,
    reference: String,
    amount: AtomicAmount,
) -> Result<()> {
    let purchase = find(client, id, thread.started_by, true)
        .await?
        .ok_or_else(|| Error::NotFound("no purchase".into()))?;
    if amount != purchase.quote.amount {
        return Err(Error::Host(
            "verified settlement differs from the exact purchase amount".into(),
        ));
    }
    if record_settlement(client, &purchase, &SettlementEvidence { reference, amount }).await? {
        record(
            client,
            &Principal::System,
            thread,
            "commerce.purchase.reconcile",
            json!({"purchase":id,"amount":amount}),
        )
        .await?;
    }
    Ok(())
}
pub(super) async fn fulfill(
    client: &impl GenericClient,
    thread: &Thread,
    id: Uuid,
    outcome: FulfillmentState,
) -> Result<()> {
    let purchase = find(client, id, thread.started_by, true)
        .await?
        .ok_or_else(|| Error::NotFound("no purchase".into()))?;
    if purchase.payment != PaymentState::Settled {
        return Err(Error::Conflict(
            "unsettled purchases cannot claim fulfillment".into(),
        ));
    }
    if matches!(
        purchase.fulfillment,
        FulfillmentState::Succeeded | FulfillmentState::Failed
    ) {
        if purchase.fulfillment == outcome {
            return Ok(());
        }
        return Err(Error::Conflict(
            "terminal fulfillment cannot be rewritten".into(),
        ));
    }
    append(client, id, purchase.payment, outcome, None).await?;
    record(
        client,
        &Principal::System,
        thread,
        "commerce.purchase.fulfillment",
        json!({"purchase":id,"outcome":outcome}),
    )
    .await
}

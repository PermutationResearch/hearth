use super::broker_types::{Prepared, Request, RetailPrice, Signing};
use super::{AtomicAmount, PurchaseQuote, retail_price};
use crate::audit::{self, Event, Outcome};
use crate::db::GenericClient;
use crate::principal::Principal;
use crate::threads::Thread;
use crate::{Error, Result};
use serde_json::{Value, json};
use tokio_postgres::Row;
use uuid::Uuid;

pub(super) async fn read(
    client: &impl GenericClient,
    id: Uuid,
    person: Uuid,
    lock: bool,
) -> Result<Option<Request>> {
    let sql = if lock {
        "SELECT * FROM payment_requests WHERE id=$1 AND person_id=$2 FOR UPDATE"
    } else {
        "SELECT * FROM payment_requests WHERE id=$1 AND person_id=$2"
    };
    client
        .query_opt(sql, &[&id, &person])
        .await?
        .map(decode)
        .transpose()
}

pub(super) fn decode(row: Row) -> Result<Request> {
    let optional = |name| -> Result<Option<Value>> { Ok(row.get::<_, Option<Value>>(name)) };
    Ok(Request {
        id: row.get("id"),
        person: row.get("person_id"),
        thread: row.get("thread_id"),
        wallet: row.get("wallet_id"),
        wallet_address: row.get("wallet_address"),
        chain_id: row.get("chain_id"),
        service: serde_json::from_value(row.get("service"))?,
        arguments: row.get("arguments"),
        state: row.get("state"),
        quote: optional("quote")?.map(serde_json::from_value).transpose()?,
        prepared: optional("prepared")?,
        signing: optional("signing")?
            .map(serde_json::from_value)
            .transpose()?,
        challenge: optional("payment_required")?,
        retail: optional("retail")?
            .map(serde_json::from_value)
            .transpose()?,
        armed: row.get("wallet_armed"),
        dispatched: row.get("dispatch_claimed"),
        result: optional("result")?,
        receipt: optional("receipt")?,
        error: row.get("error"),
    })
}

pub(super) fn person(who: &Principal) -> Result<Uuid> {
    who.user_id()
        .ok_or_else(|| Error::Denied("purchases require a signed-in person".into()))
}
pub(super) async fn wallet(
    client: &impl GenericClient,
    person: Uuid,
    id: Uuid,
) -> Result<(String, i64)> {
    let row=client.query_opt("SELECT address,chain_id FROM wallet_links WHERE id=$1 AND person_id=$2 AND unlinked_at IS NULL FOR SHARE", &[&id,&person]).await?.ok_or_else(|| Error::Denied("an active personal wallet link is required".into()))?;
    Ok((row.get(0), row.get(1)))
}
pub(super) async fn active(client: &impl GenericClient, request: &Request) -> Result<()> {
    let (address, chain) = wallet(client, request.person, request.wallet).await?;
    if address != request.wallet_address || chain != request.chain_id {
        return Err(Error::Denied("purchase wallet changed".into()));
    }
    Ok(())
}
pub(super) async fn audit(
    client: &impl GenericClient,
    who: &Principal,
    thread: &Thread,
    action: &str,
    id: Uuid,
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
            detail: json!({"purchase":id,"thread":thread.id}),
        },
    )
    .await?;
    Ok(())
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

pub(super) fn validate_prepared(
    request: &Request,
    prepared: &Prepared,
    now: i64,
) -> Result<Option<RetailPrice>> {
    let quote = &prepared.quote;
    let service = &request.service;
    if quote.protocol != service.protocol
        || quote.network != service.network
        || !quote.asset.eq_ignore_ascii_case(&service.asset)
        || !quote.recipient.eq_ignore_ascii_case(&service.recipient)
        || quote.amount.units() <= 0
        || quote.amount > service.max_amount
        || quote.expires_at <= now
        || quote.expires_at > now + 3600
        || !prepared.prepared.is_object()
        || !prepared.payment_required.is_object()
    {
        return Err(Error::Host(
            "payment helper returned terms outside the configured service policy".into(),
        ));
    }
    let policy = super::SpendPolicy {
        payer: request.person,
        thread: request.thread,
        protocol: quote.protocol.clone(),
        network: quote.network.clone(),
        asset: quote.asset.clone(),
        recipient: quote.recipient.clone(),
        available: service.max_amount,
        expires_at: quote.expires_at,
        revoked: false,
    };
    super::authorize(
        &policy,
        request.person,
        request.thread,
        quote,
        request.id,
        now,
    )?;
    validate_signing(
        &prepared.signing,
        quote,
        &request.wallet_address,
        request.chain_id,
        now,
    )?;
    let retail = if service.mode == "retail" {
        let wholesale = service
            .wholesale_amount
            .ok_or_else(|| Error::Invalid("retail wholesale amount is missing".into()))?;
        let amount = retail_price(
            wholesale,
            service.markup_basis_points.unwrap_or(0),
            AtomicAmount::parse("0")?,
        )?;
        if amount != quote.amount {
            return Err(Error::Host(
                "retail quote differs from configured price".into(),
            ));
        }
        Some(RetailPrice {
            wholesale_amount: wholesale,
            retail_amount: amount,
            margin_amount: AtomicAmount::parse(&(amount.units() - wholesale.units()).to_string())?,
        })
    } else {
        None
    };
    if prepared.retail != retail {
        return Err(Error::Host(
            "payment helper returned inconsistent retail accounting".into(),
        ));
    }
    Ok(retail)
}
fn same(value: &Value, expected: &str) -> bool {
    value
        .as_str()
        .is_some_and(|s| s.eq_ignore_ascii_case(expected))
}
fn integer(value: &Value) -> Option<i64> {
    value
        .as_str()
        .and_then(|s| s.parse().ok())
        .or_else(|| value.as_i64())
}
fn validate_signing(
    signing: &Signing,
    quote: &PurchaseQuote,
    address: &str,
    chain: i64,
    now: i64,
) -> Result<()> {
    let valid = if quote.protocol == "x402" {
        if signing.method != "eth_signTypedData_v4"
            || signing.broadcasts
            || signing.params.len() != 2
            || !same(&signing.params[0], address)
        {
            false
        } else {
            let data = signing.params[1]
                .as_str()
                .and_then(|s| serde_json::from_str::<Value>(s).ok())
                .unwrap_or(Value::Null);
            data["primaryType"] == "TransferWithAuthorization"
                && integer(&data["domain"]["chainId"]) == Some(chain)
                && same(&data["domain"]["verifyingContract"], &quote.asset)
                && same(&data["message"]["from"], address)
                && same(&data["message"]["to"], &quote.recipient)
                && integer(&data["message"]["value"]) == Some(quote.amount.units())
                && integer(&data["message"]["validBefore"])
                    .is_some_and(|n| n > now && n <= quote.expires_at)
                && integer(&data["message"]["validAfter"]).is_some_and(|n| n <= now)
        }
    } else if signing.method != "eth_sendTransaction"
        || !signing.broadcasts
        || signing.params.len() != 1
    {
        false
    } else {
        let tx = &signing.params[0];
        let data = tx["data"].as_str().unwrap_or_default();
        let expected = format!(
            "0x95777d59{:0>64}{:064x}",
            quote.recipient[2..].to_ascii_lowercase(),
            quote.amount.units()
        );
        tx.as_object().is_some_and(|o| {
            o.keys()
                .all(|k| ["from", "to", "data", "chainId", "value"].contains(&k.as_str()))
        }) && same(&tx["from"], address)
            && same(&tx["to"], &quote.asset)
            && tx["value"] == "0x0"
            && tx["chainId"]
                .as_str()
                .is_some_and(|s| s.eq_ignore_ascii_case(&format!("0x{chain:x}")))
            && data.len() == 202
            && data.to_ascii_lowercase().starts_with(&expected)
            && data[2..].bytes().all(|b| b.is_ascii_hexdigit())
    };
    if !valid {
        return Err(Error::Host(
            "wallet signing instruction differs from the approved payment terms".into(),
        ));
    }
    Ok(())
}
pub(super) fn same_identity(
    request: &Request,
    thread: Uuid,
    service: &str,
    wallet: Uuid,
    arguments: &Value,
) -> Result<()> {
    if request.thread != thread
        || request.service.id != service
        || request.wallet != wallet
        || request.arguments != *arguments
    {
        return Err(Error::Conflict(
            "purchase identity was reused with different arguments".into(),
        ));
    }
    Ok(())
}

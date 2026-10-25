//! Binds purchases to the approved person, thread, offer and exact asset budget.

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::AtomicAmount;
use crate::{Error, Result};

/// Immutable normalized offer matching the private payment helper contract.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PurchaseQuote {
    pub protocol: String,
    pub request_digest: String,
    pub offer_digest: String,
    pub network: String,
    pub asset: String,
    pub recipient: String,
    pub amount: AtomicAmount,
    pub expires_at: i64,
}

/// Explicit spending scope read from authoritative control-plane records.
#[derive(Clone, Debug)]
pub struct SpendPolicy {
    pub payer: Uuid,
    pub thread: Uuid,
    pub protocol: String,
    pub network: String,
    pub asset: String,
    pub recipient: String,
    pub available: AtomicAmount,
    pub expires_at: i64,
    pub revoked: bool,
}

/// Purchase fields to authenticate at the gateway before a helper may sign.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ExecutionPermit {
    pub purchase_id: Uuid,
    pub request_digest: String,
    pub offer_digest: String,
    pub max_amount: AtomicAmount,
    pub expires_at: i64,
}

/// Validates consent scope before reserving funds or issuing an authenticated permit.
///
/// This pure check neither reserves funds nor proves wallet ownership or machine
/// access. The serialized permit fields alone are not a bearer credential.
///
/// # Errors
/// Rejects expired/revoked scope, a changed payer/thread/offer or excess spend.
pub fn authorize(
    policy: &SpendPolicy,
    payer: Uuid,
    thread: Uuid,
    quote: &PurchaseQuote,
    purchase_id: Uuid,
    now: i64,
) -> Result<ExecutionPermit> {
    let digest = |text: &str| {
        text.len() == 64
            && text
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    };
    if now < 0
        || policy.revoked
        || payer != policy.payer
        || thread != policy.thread
        || now >= policy.expires_at.min(quote.expires_at)
        || !matches!(quote.protocol.as_str(), "x402" | "mpp")
        || policy.protocol != quote.protocol
        || policy.network.is_empty()
        || policy.network != quote.network
        || policy.asset.is_empty()
        || policy.asset != quote.asset
        || policy.recipient.is_empty()
        || policy.recipient != quote.recipient
        || quote.amount.units() == 0
        || quote.amount > policy.available
        || !digest(&quote.request_digest)
        || !digest(&quote.offer_digest)
    {
        return Err(Error::Denied(
            "purchase differs from its spending authorization".into(),
        ));
    }
    Ok(ExecutionPermit {
        purchase_id,
        request_digest: quote.request_digest.clone(),
        offer_digest: quote.offer_digest.clone(),
        max_amount: quote.amount,
        expires_at: policy.expires_at.min(quote.expires_at),
    })
}

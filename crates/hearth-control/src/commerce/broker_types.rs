use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

use super::{AtomicAmount, PaymentService, PurchaseQuote};

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct NewPurchase {
    pub id: Uuid,
    pub service_id: String,
    pub wallet_id: Uuid,
    pub arguments: Value,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct RetailPrice {
    pub wholesale_amount: AtomicAmount,
    pub retail_amount: AtomicAmount,
    pub margin_amount: AtomicAmount,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Signing {
    pub method: String,
    pub params: Vec<Value>,
    pub broadcasts: bool,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Prepared {
    pub quote: PurchaseQuote,
    pub prepared: Value,
    pub signing: Signing,
    pub payment_required: Value,
    pub retail: Option<RetailPrice>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Executed {
    pub receipt: Value,
    pub settlement: VerifiedSettlement,
    pub result: Value,
    pub fulfillment: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct VerifiedSettlement {
    pub reference: String,
    pub amount: AtomicAmount,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Fulfilled {
    pub result: Value,
    pub fulfillment: String,
}

#[derive(Debug, Serialize)]
pub struct PurchaseView {
    pub id: Uuid,
    pub thread_id: Uuid,
    pub service_id: String,
    pub service_name: String,
    pub mode: String,
    pub protocol: String,
    pub wallet_id: Uuid,
    pub wallet_address: String,
    pub chain_id: i64,
    pub state: String,
    pub quote: Option<PurchaseQuote>,
    pub retail: Option<RetailPrice>,
    pub signing: Option<Signing>,
    pub result: Option<Value>,
    pub receipt: Option<Value>,
    pub error: Option<String>,
}

pub(crate) struct Request {
    pub id: Uuid,
    pub person: Uuid,
    pub thread: Uuid,
    pub wallet: Uuid,
    pub wallet_address: String,
    pub chain_id: i64,
    pub service: PaymentService,
    pub arguments: Value,
    pub state: String,
    pub quote: Option<PurchaseQuote>,
    pub prepared: Option<Value>,
    pub signing: Option<Signing>,
    pub challenge: Option<Value>,
    pub retail: Option<RetailPrice>,
    pub armed: bool,
    pub dispatched: bool,
    pub result: Option<Value>,
    pub receipt: Option<Value>,
    pub error: Option<String>,
}

impl Request {
    pub fn view(&self) -> PurchaseView {
        PurchaseView {
            id: self.id,
            thread_id: self.thread,
            service_id: self.service.id.clone(),
            service_name: self.service.name.clone(),
            mode: self.service.mode.clone(),
            protocol: self.service.protocol.clone(),
            wallet_id: self.wallet,
            wallet_address: self.wallet_address.clone(),
            chain_id: self.chain_id,
            state: self.state.clone(),
            quote: self.quote.clone(),
            retail: self.retail.clone(),
            signing: if self.state == "approved" && !self.armed {
                self.signing.clone()
            } else {
                None
            },
            result: self.result.clone(),
            receipt: self.receipt.clone(),
            error: self.error.clone(),
        }
    }
}

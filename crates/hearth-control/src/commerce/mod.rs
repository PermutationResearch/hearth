//! Exact retail prices and purchase authorization shared by gateway drivers.

mod broker;
mod broker_execute;
mod broker_ledger;
mod broker_store;
mod broker_types;
mod config;
mod driver;
pub(crate) mod http;
mod mcp;
mod policy;
mod pricing;
mod store;

pub use policy::{ExecutionPermit, PurchaseQuote, SpendPolicy, authorize};
pub use pricing::{AtomicAmount, retail_price};
pub use store::{
    CommerceLedger, FulfillmentState, NewAllowance, PaymentState, Purchase, PurchaseReservation,
    SettlementEvidence,
};

pub use broker::PurchaseBroker;
pub use broker_types::{NewPurchase, PurchaseView, RetailPrice, Signing};
pub use config::{PaymentService, PaymentsConfig};

use super::broker_ledger as ledger;
use super::broker_store as store;
use super::broker_types::{Executed, Fulfilled, PurchaseView, Request};
use super::{FulfillmentState, PaymentState, PurchaseBroker};
use crate::db::GenericClient;
use crate::hostrpc::HostRpc;
use crate::principal::Principal;
use crate::service::Control;
use crate::threads::{Thread, Threads};
use crate::{Error, Result};
use serde_json::{Value, json};
use uuid::Uuid;

impl PurchaseBroker {
    pub async fn submit<R: HostRpc>(
        &self,
        control: &Control<R>,
        threads: &Threads,
        who: &Principal,
        id: Uuid,
        proof: Value,
    ) -> Result<PurchaseView> {
        let (_, thread) = self.request(control, threads, who, id).await?;
        let person = store::person(who)?;
        let config = self.configured()?;
        let request = {
            let mut client = self.pool.get().await?;
            let tx = client.transaction().await?;
            let request = store::read(&tx, id, person, true)
                .await?
                .ok_or_else(|| Error::NotFound("no purchase".into()))?;
            if matches!(request.state.as_str(), "completed" | "failed" | "cancelled") {
                return Ok(request.view());
            }
            if request.dispatched {
                if request.service.mode != "retail" || request.receipt.is_none() {
                    return Ok(request.view());
                }
            } else {
                if request.state != "approved"
                    && !(request.armed
                        && matches!(request.state.as_str(), "submitted" | "uncertain"))
                {
                    return Err(Error::Conflict("purchase needs explicit approval".into()));
                }
                if !request.armed {
                    store::active(&tx, &request).await?;
                    if config.service(&request.service.id)? != &request.service {
                        return Err(Error::Denied(
                            "service configuration changed; create a new quote".into(),
                        ));
                    }
                    ledger::submit(&tx, who, &thread, id).await?;
                }
                // Armed MPP only verifies the already-authorized on-chain effect,
                // using the immutable payer even if its wallet link was removed.
                tx.execute("UPDATE payment_requests SET state='submitted',dispatch_claimed=true,error=NULL,updated_at=clock_timestamp() WHERE id=$1",&[&id]).await?;
                store::audit(&tx, who, &thread, "commerce.purchase.dispatch", id).await?;
            }
            tx.commit().await?;
            request
        };
        if request.dispatched {
            return self
                .fulfill_retail(control, threads, who, &thread, &request)
                .await;
        }
        let response=config.call(json!({"op":"execute","purchase_id":id,"service":request.service,"wallet_address":request.wallet_address,"prepared":request.prepared,"proof":proof,"allow_loopback":config.allow_loopback})).await.and_then(|v|serde_json::from_value::<Executed>(v).map_err(|_|Error::Host("payment helper returned an invalid execution result".into())));
        let executed = match response {
            Ok(v) if v.receipt.is_object() => v,
            _ => {
                return self
                    .mark_uncertain(
                        &thread,
                        &request,
                        "Payment outcome is uncertain. This purchase will not be repeated.",
                    )
                    .await;
            }
        };
        if (request.service.mode == "retail" && executed.fulfillment != "not_started")
            || (request.service.mode == "direct"
                && !matches!(
                    executed.fulfillment.as_str(),
                    "succeeded" | "failed" | "uncertain"
                ))
        {
            return self
                .mark_uncertain(
                    &thread,
                    &request,
                    "Payment outcome is uncertain. The helper returned an incomplete result.",
                )
                .await;
        }
        let paid = match self.record_payment(&thread, &request, &executed).await {
            Ok(view) => view,
            Err(_) => {
                return self
                    .mark_uncertain(
                        &thread,
                        &request,
                        "Payment evidence needs reconciliation. Upstream fulfillment was not repeated.",
                    )
                    .await;
            }
        };
        if request.service.mode == "direct" {
            return Ok(paid);
        }
        self.fulfill_retail(control, threads, who, &thread, &request)
            .await
    }

    async fn fulfill_retail<R: HostRpc>(
        &self,
        control: &Control<R>,
        threads: &Threads,
        who: &Principal,
        thread: &Thread,
        request: &Request,
    ) -> Result<PurchaseView> {
        let config = self.configured()?;
        let id = request.id;
        // Unique settlement evidence commits before wholesale access. A retry
        // may claim never-started fulfillment, but never repeats payment.
        if super::store::context(control, threads, who, request.thread)
            .await
            .is_err()
        {
            return self
                .mark_uncertain(
                    thread,
                    request,
                    "Payment settled, but current permission no longer allows fulfillment.",
                )
                .await;
        }
        {
            let mut client = self.pool.get().await?;
            let tx = client.transaction().await?;
            let current = store::read(&tx, id, request.person, true)
                .await?
                .ok_or_else(|| Error::NotFound("no purchase".into()))?;
            let purchase = super::store::find(&tx, id, request.person, true)
                .await?
                .ok_or_else(|| Error::NotFound("no purchase".into()))?;
            if current.service.mode != "retail"
                || current.receipt.is_none()
                || purchase.payment != PaymentState::Settled
            {
                return Err(Error::Conflict(
                    "retail fulfillment requires a settled purchase".into(),
                ));
            }
            if tx.execute("UPDATE payment_requests SET fulfillment_claimed=true WHERE id=$1 AND fulfillment_claimed=false",&[&id]).await? != 1 {
                return Ok(current.view());
            }
            tx.commit().await?;
        }
        let result=config.call(json!({"op":"fulfill","purchase_id":id,"service":request.service,"prepared":request.prepared,"allow_loopback":config.allow_loopback})).await.and_then(|v|serde_json::from_value::<Fulfilled>(v).map_err(|_|Error::Host("payment helper returned an invalid fulfillment result".into())));
        match result {
            Ok(v) if matches!(v.fulfillment.as_str(), "succeeded" | "failed") => {
                self.finish(thread, request, v.result, &v.fulfillment).await
            }
            _ => {
                self.mark_uncertain(
                    thread,
                    request,
                    "Payment settled; upstream fulfillment is uncertain and will not be repeated.",
                )
                .await
            }
        }
    }
    async fn record_payment(
        &self,
        thread: &Thread,
        request: &Request,
        result: &Executed,
    ) -> Result<PurchaseView> {
        let mut client = self.pool.get().await?;
        let tx = client.transaction().await?;
        store::read(&tx, request.id, request.person, true)
            .await?
            .ok_or_else(|| Error::NotFound("no purchase".into()))?;
        ledger::settle(
            &tx,
            thread,
            request.id,
            result.settlement.reference.clone(),
            result.settlement.amount,
        )
        .await?;
        tx.execute(
            "UPDATE payment_requests SET receipt=$2,updated_at=clock_timestamp() WHERE id=$1",
            &[&request.id, &result.receipt],
        )
        .await?;
        let view = if request.service.mode == "direct" {
            // The helper already observed the direct tool outcome. Commit it
            // with settlement so an interruption cannot discard known results.
            self.finish_in(&tx, thread, request, &result.result, &result.fulfillment)
                .await?
        } else {
            store::read(&tx, request.id, request.person, false)
                .await?
                .ok_or_else(|| Error::NotFound("no purchase".into()))?
                .view()
        };
        tx.commit().await?;
        Ok(view)
    }
    async fn mark_uncertain(
        &self,
        thread: &Thread,
        request: &Request,
        message: &str,
    ) -> Result<PurchaseView> {
        let mut client = self.pool.get().await?;
        let tx = client.transaction().await?;
        let current = store::read(&tx, request.id, request.person, true)
            .await?
            .ok_or_else(|| Error::NotFound("no purchase".into()))?;
        if matches!(current.state.as_str(), "completed" | "failed") {
            return Ok(current.view());
        }
        ledger::uncertain(&tx, thread, request.id).await?;
        tx.execute("UPDATE payment_requests SET state='uncertain',error=$2,updated_at=clock_timestamp() WHERE id=$1",&[&request.id,&message]).await?;
        let view = store::read(&tx, request.id, request.person, false)
            .await?
            .ok_or_else(|| Error::NotFound("no purchase".into()))?
            .view();
        tx.commit().await?;
        Ok(view)
    }
    async fn finish(
        &self,
        thread: &Thread,
        request: &Request,
        result: Value,
        fulfillment: &str,
    ) -> Result<PurchaseView> {
        let mut client = self.pool.get().await?;
        let tx = client.transaction().await?;
        let view = self
            .finish_in(&tx, thread, request, &result, fulfillment)
            .await?;
        tx.commit().await?;
        Ok(view)
    }

    async fn finish_in(
        &self,
        tx: &impl GenericClient,
        thread: &Thread,
        request: &Request,
        result: &Value,
        fulfillment: &str,
    ) -> Result<PurchaseView> {
        let current = store::read(tx, request.id, request.person, true)
            .await?
            .ok_or_else(|| Error::NotFound("no purchase".into()))?;
        if matches!(current.state.as_str(), "completed" | "failed") {
            return Ok(current.view());
        }
        let (outcome, state) = match fulfillment {
            "succeeded" => (FulfillmentState::Succeeded, "completed"),
            "failed" => (FulfillmentState::Failed, "failed"),
            "uncertain" => (FulfillmentState::Uncertain, "uncertain"),
            _ => return Err(Error::Host("invalid tool fulfillment outcome".into())),
        };
        ledger::fulfill(tx, thread, request.id, outcome).await?;
        if let Some(retail) = &request.retail {
            let wholesale = (fulfillment == "succeeded").then_some(retail.wholesale_amount.units());
            tx.execute("INSERT INTO commerce_retail_accounting(purchase_id,retail_units,quoted_wholesale_units,wholesale_units,fulfillment) VALUES($1,$2,$3,$4,$5)",&[&request.id,&retail.retail_amount.units(),&retail.wholesale_amount.units(),&wholesale,&fulfillment]).await?;
        }
        let unknown = fulfillment == "uncertain";
        let stored = (!(unknown && result.is_null())).then_some(result);
        let error = unknown.then_some(
            "Payment settled; the vendor tool outcome is uncertain and will not be repeated.",
        );
        tx.execute("UPDATE payment_requests SET state=$2,result=$3,error=$4,updated_at=clock_timestamp() WHERE id=$1",&[&request.id,&state,&stored,&error]).await?;
        Ok(store::read(tx, request.id, request.person, false)
            .await?
            .ok_or_else(|| Error::NotFound("no purchase".into()))?
            .view())
    }
}

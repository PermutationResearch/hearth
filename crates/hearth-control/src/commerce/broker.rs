//! Foreground purchase orchestration. Every effect follows a durable claim.
use super::PaymentsConfig;
use super::broker_ledger as ledger;
use super::broker_store as store;
use super::broker_types::{NewPurchase, Prepared, PurchaseView, Request};
use crate::db::GenericClient;
use crate::hostrpc::HostRpc;
use crate::principal::Principal;
use crate::service::Control;
use crate::threads::{Thread, Threads};
use crate::{Error, Result};
use deadpool_postgres::Pool;
use serde_json::{Value, json};
use uuid::Uuid;

#[derive(Clone)]
pub struct PurchaseBroker {
    pub(super) pool: Pool,
    pub(super) config: Option<PaymentsConfig>,
    pub(super) origin: String,
}
impl PurchaseBroker {
    pub fn new(pool: Pool, config: Option<PaymentsConfig>, origin: String) -> Self {
        Self {
            pool,
            config,
            origin,
        }
    }
    pub(super) fn configured(&self) -> Result<&PaymentsConfig> {
        let config = self
            .config
            .as_ref()
            .ok_or_else(|| Error::Denied("payments are not configured".into()))?;
        config.validate()?;
        Ok(config)
    }
    pub fn catalog(&self) -> Result<Value> {
        let Some(config) = &self.config else {
            return Ok(json!({"available":false,"services":[]}));
        };
        config.validate()?;
        Ok(
            json!({"available":true,"services":config.services.iter().map(|s|json!({"id":s.id,"name":s.name,"mode":s.mode,"protocol":s.protocol,"network":s.network,"asset":s.asset,"recipient":s.recipient,"max_amount":s.max_amount})).collect::<Vec<_>>()}),
        )
    }
    pub async fn list<R: HostRpc>(
        &self,
        control: &Control<R>,
        threads: &Threads,
        who: &Principal,
        thread: Uuid,
    ) -> Result<Vec<PurchaseView>> {
        super::store::context(control, threads, who, thread).await?;
        let person = store::person(who)?;
        let client = self.pool.get().await?;
        client.query("SELECT * FROM payment_requests WHERE thread_id=$1 AND person_id=$2 ORDER BY created_at DESC,id LIMIT 200",&[&thread,&person]).await?.into_iter().map(|r|store::decode(r).map(|r|r.view())).collect()
    }
    pub(super) async fn request<R: HostRpc>(
        &self,
        control: &Control<R>,
        threads: &Threads,
        who: &Principal,
        id: Uuid,
    ) -> Result<(Request, Thread)> {
        let person = store::person(who)?;
        let request = {
            let client = self.pool.get().await?;
            store::read(&*client, id, person, false)
                .await?
                .ok_or_else(|| Error::NotFound("no purchase".into()))?
        };
        let thread = super::store::context(control, threads, who, request.thread).await?;
        Ok((request, thread))
    }
    pub async fn show<R: HostRpc>(
        &self,
        control: &Control<R>,
        threads: &Threads,
        who: &Principal,
        id: Uuid,
    ) -> Result<PurchaseView> {
        Ok(self.request(control, threads, who, id).await?.0.view())
    }
    pub async fn create<R: HostRpc>(
        &self,
        control: &Control<R>,
        threads: &Threads,
        who: &Principal,
        thread_id: Uuid,
        input: NewPurchase,
    ) -> Result<PurchaseView> {
        let thread = super::store::context(control, threads, who, thread_id).await?;
        let person = store::person(who)?;
        if !input.arguments.is_object() || serde_json::to_vec(&input.arguments)?.len() > 262_144 {
            return Err(Error::Invalid(
                "tool arguments must be a bounded JSON object".into(),
            ));
        }
        {
            let client = self.pool.get().await?;
            if let Some(existing) = store::read(&*client, input.id, person, false).await? {
                store::same_identity(
                    &existing,
                    thread_id,
                    &input.service_id,
                    input.wallet_id,
                    &input.arguments,
                )?;
                return Ok(existing.view());
            }
        }
        let config = self.configured()?;
        let service = config.service(&input.service_id)?.clone();
        let request = {
            let mut client = self.pool.get().await?;
            let tx = client.transaction().await?;
            let (address, chain) = store::wallet(&tx, person, input.wallet_id).await?;
            if chain != service.chain_id()? {
                return Err(Error::Denied("linked wallet is on another network".into()));
            }
            let inserted=tx.execute("INSERT INTO payment_requests(id,person_id,thread_id,wallet_id,wallet_address,chain_id,service,arguments,state) VALUES($1,$2,$3,$4,$5,$6,$7,$8,'preparing') ON CONFLICT DO NOTHING",&[&input.id,&person,&thread_id,&input.wallet_id,&address,&chain,&serde_json::to_value(&service)?,&input.arguments]).await?;
            let existing = store::read(&tx, input.id, person, false)
                .await?
                .ok_or_else(|| Error::Conflict("purchase identity is unavailable".into()))?;
            store::same_identity(
                &existing,
                thread_id,
                &input.service_id,
                input.wallet_id,
                &input.arguments,
            )?;
            if inserted == 0 {
                return Ok(existing.view());
            }
            store::audit(&tx, who, &thread, "commerce.quote.prepare", input.id).await?;
            tx.commit().await?;
            existing
        };
        let resource = format!(
            "{}/mcp/{}/purchases/{}/{}",
            self.origin, thread_id, input.id, service.id
        );
        let response=config.call(json!({"op":"prepare","purchase_id":input.id,"service":service,"wallet_address":request.wallet_address,"arguments":input.arguments,"resource":resource,"allow_loopback":config.allow_loopback})).await;
        let prepared = response.and_then(|v| {
            serde_json::from_value::<Prepared>(v)
                .map_err(|_| Error::Host("payment helper returned invalid prepared terms".into()))
        });
        let mut client = self.pool.get().await?;
        let tx = client.transaction().await?;
        let current = store::read(&tx, input.id, person, true)
            .await?
            .ok_or_else(|| Error::NotFound("no purchase".into()))?;
        if current.state != "preparing" {
            return Ok(current.view());
        }
        let now = store::now(&tx).await?;
        match prepared.and_then(|p| store::validate_prepared(&request, &p, now).map(|r| (p, r))) {
            Ok((prepared, retail)) => {
                tx.execute("UPDATE payment_requests SET state='quoted',quote=$2,prepared=$3,signing=$4,payment_required=$5,retail=$6,updated_at=clock_timestamp() WHERE id=$1",&[&input.id,&serde_json::to_value(&prepared.quote)?,&prepared.prepared,&serde_json::to_value(&prepared.signing)?,&prepared.payment_required,&retail.as_ref().map(serde_json::to_value).transpose()?]).await?;
                store::audit(&tx, who, &thread, "commerce.quote.ready", input.id).await?;
            }
            Err(_) => {
                tx.execute("UPDATE payment_requests SET state='failed',error='Could not prepare a payment quote. No payment was authorized.',updated_at=clock_timestamp() WHERE id=$1",&[&input.id]).await?;
            }
        }
        let view = store::read(&tx, input.id, person, false)
            .await?
            .ok_or_else(|| Error::NotFound("no purchase".into()))?
            .view();
        tx.commit().await?;
        Ok(view)
    }
    pub async fn approve<R: HostRpc>(
        &self,
        control: &Control<R>,
        threads: &Threads,
        who: &Principal,
        id: Uuid,
    ) -> Result<PurchaseView> {
        who.require_recent_sign_in("Approving a purchase")?;
        let (_, thread) = self.request(control, threads, who, id).await?;
        let person = store::person(who)?;
        let config = self.configured()?;
        let mut client = self.pool.get().await?;
        let tx = client.transaction().await?;
        let request = store::read(&tx, id, person, true)
            .await?
            .ok_or_else(|| Error::NotFound("no purchase".into()))?;
        if request.state != "quoted" {
            return Ok(request.view());
        }
        if config.service(&request.service.id)? != &request.service {
            return Err(Error::Denied(
                "service configuration changed; create a new quote".into(),
            ));
        }
        store::active(&tx, &request).await?;
        let quote = request
            .quote
            .as_ref()
            .ok_or_else(|| Error::Conflict("quote preparation has not completed".into()))?;
        ledger::reserve(&tx, who, &thread, id, quote).await?;
        let signing = request
            .signing
            .clone()
            .ok_or_else(|| Error::Host("quote has no wallet signing instruction".into()))?;
        if signing.broadcasts {
            ledger::submit(&tx, who, &thread, id).await?;
        }
        let state = if signing.broadcasts {
            "submitted"
        } else {
            "approved"
        };
        tx.execute("UPDATE payment_requests SET state=$3,allowance_id=$1,wallet_armed=$2,updated_at=clock_timestamp() WHERE id=$1",&[&id,&signing.broadcasts,&state]).await?;
        store::audit(&tx, who, &thread, "commerce.purchase.approve", id).await?;
        let mut view = store::read(&tx, id, person, false)
            .await?
            .ok_or_else(|| Error::NotFound("no purchase".into()))?
            .view();
        // Broadcasting instructions are returned once, after submission is durable.
        view.signing = Some(signing);
        tx.commit().await?;
        Ok(view)
    }
    pub async fn cancel<R: HostRpc>(
        &self,
        control: &Control<R>,
        threads: &Threads,
        who: &Principal,
        id: Uuid,
    ) -> Result<PurchaseView> {
        let (_, thread) = self.request(control, threads, who, id).await?;
        let person = store::person(who)?;
        let mut client = self.pool.get().await?;
        let tx = client.transaction().await?;
        let request = store::read(&tx, id, person, true)
            .await?
            .ok_or_else(|| Error::NotFound("no purchase".into()))?;
        if matches!(
            request.state.as_str(),
            "cancelled" | "completed" | "failed" | "uncertain"
        ) {
            return Ok(request.view());
        }
        if request.armed || request.dispatched {
            ledger::uncertain(&tx, &thread, id).await?;
            tx.execute("UPDATE payment_requests SET state='uncertain',error='A wallet action may already have sent funds. Exposure remains held; this purchase will not be repeated.',updated_at=clock_timestamp() WHERE id=$1",&[&id]).await?;
        } else {
            if request.state == "approved" {
                ledger::cancel(&tx, who, &thread, id).await?;
            }
            tx.execute("UPDATE payment_requests SET state='cancelled',updated_at=clock_timestamp() WHERE id=$1",&[&id]).await?;
        }
        store::audit(&tx, who, &thread, "commerce.purchase.cancel", id).await?;
        let view = store::read(&tx, id, person, false)
            .await?
            .ok_or_else(|| Error::NotFound("no purchase".into()))?
            .view();
        tx.commit().await?;
        Ok(view)
    }
    /// The stored payment challenge, served only once the person's approval is
    /// journaled: a client pays from it, so an earlier challenge would let a
    /// payment precede the decision. `None` while nothing awaits payment.
    pub(crate) async fn challenge<R: HostRpc>(
        &self,
        control: &Control<R>,
        threads: &Threads,
        who: &Principal,
        id: Uuid,
    ) -> Result<Option<Value>> {
        let (request, _) = self.request(control, threads, who, id).await?;
        let awaiting_payment = !request.dispatched
            && (request.state == "approved" || (request.armed && request.state == "submitted"));
        if !awaiting_payment {
            return Ok(None);
        }
        request
            .challenge
            .map(Some)
            .ok_or_else(|| Error::Conflict("payment quote is not ready".into()))
    }
}

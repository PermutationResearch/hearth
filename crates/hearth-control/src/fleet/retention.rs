//! Owner-authorized, bounded retention of stopped diagnostic workers.
use super::store::{Attempt, FleetStore, authorize, event};
use crate::db::GenericClient;
use crate::principal::Principal;
use crate::{Error, Result};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use uuid::Uuid;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RetainedDiagnostic {
    pub attempt_id: Uuid,
    pub operation_id: Uuid,
    pub epoch: i64,
    pub resource_id: String,
    pub authorized_by: Uuid,
    pub retain_hours: i32,
    pub delete_after: String,
    pub manifest: Value,
    pub receipt: Option<Value>,
}
impl FleetStore {
    /// An explicit discard decision preserves the journal and bounded metadata;
    /// it does not assert that uncollected worker files have been recovered.
    pub async fn authorize_retention(
        &self,
        who: &Principal,
        run: Uuid,
        attempt: Uuid,
        resource: &str,
        retain_hours: i32,
        acknowledge_discard: bool,
    ) -> Result<RetainedDiagnostic> {
        if !(1..=168).contains(&retain_hours) || !acknowledge_discard {
            return Err(Error::Invalid(
                "choose 1..168 retention hours and acknowledge discarding uncollected worker files"
                    .into(),
            ));
        }
        if resource.is_empty() || resource.len() > 500 || resource.chars().any(char::is_control) {
            return Err(Error::Invalid("invalid diagnostic worker resource".into()));
        }
        let user = who.user_id().ok_or_else(|| {
            Error::Denied("diagnostic retention requires the initiating person".into())
        })?;
        let mut c = self.pool.get().await?;
        let tx = c.transaction().await?;
        // A cancelled run still needs an authorized disposal decision. The usual
        // active-run mutation scope deliberately does not serve this operation.
        let r = tx
            .query_opt(
                "SELECT started_by,team_id,machine_id FROM fleet_runs WHERE id=$1 FOR UPDATE",
                &[&run],
            )
            .await?
            .ok_or_else(|| Error::NotFound("fleet not found".into()))?;
        if r.get::<_, Uuid>(0) != user {
            return Err(Error::Denied(
                "only the initiating person may retain diagnostic workers".into(),
            ));
        }
        authorize(&tx, user, r.get(1), r.get(2), true).await?;
        let row=tx.query_opt("SELECT a.epoch,a.state,a.worker_thread,a.error,a.base_head,a.proposal_head,e.operation_id,e.ownership_name,e.backend,e.resource_id,e.state,e.joined,a.receipt,i.task_id FROM fleet_attempts a JOIN fleet_items i ON i.id=a.item_id JOIN fleet_environments e ON e.attempt_id=a.id WHERE a.id=$1 AND i.run_id=$2 FOR UPDATE OF a,i,e",&[&attempt,&run]).await?.ok_or_else(||Error::NotFound("fleet attempt environment not found".into()))?;
        let epoch: i64 = row.get(0);
        if !matches!(
            row.get::<_, String>(1).as_str(),
            "uncertain" | "failed" | "cancelled"
        ) || row.get::<_, Option<String>>(9).as_deref() != Some(resource)
            || row.get::<_, String>(10) != "stopped"
            || !row.get::<_, bool>(11)
            || row.get::<_, Option<Value>>(12).is_some()
        {
            return Err(Error::Conflict("retain only this exact joined stopped diagnostic worker without an artifact receipt".into()));
        }
        if tx
            .query_opt(
                "SELECT attempt_id FROM fleet_diagnostic_retention WHERE attempt_id=$1",
                &[&attempt],
            )
            .await?
            .is_some()
        {
            return Err(Error::Conflict(
                "diagnostic retention was already decided".into(),
            ));
        }
        let operation = Uuid::new_v4();
        let time=tx.query_one("WITH t AS (SELECT clock_timestamp() AS at) SELECT to_jsonb(at)#>>'{}',to_jsonb(at+make_interval(hours=>$1::integer))#>>'{}' FROM t",&[&retain_hours]).await?;
        let authorized_at: String = time.get(0);
        let delete_after: String = time.get(1);
        let worker: Option<Uuid> = row.get(2);
        let journal=tx.query_one("SELECT coalesce(max(seq),0), (SELECT encode(hash,'hex') FROM thread_events WHERE thread_id=$1 ORDER BY seq DESC LIMIT 1) FROM thread_events WHERE thread_id=$1",&[&worker]).await?;
        let error: Option<String> = row.get(3);
        let manifest = json!({
            "version":1,"attempt_id":attempt,"operation_id":operation,"epoch":epoch,
            "resource_id":resource,"authorized_by":user,"retain_hours":retain_hours,
            "delete_after":delete_after,"discard_uncollected":true,
            "diagnostic_metadata":{
                "run_id":run,"task_id":row.get::<_,i64>(13),"worker_thread":worker,
                "journal_watermark":journal.get::<_,i64>(0),"journal_sha256":journal.get::<_,Option<String>>(1),
                "attempt_state":row.get::<_,String>(1),"error_present":error.is_some(),
                "error_sha256":error.as_ref().map(|v|format!("{:x}",Sha256::digest(v.as_bytes()))),
                "base_head":row.get::<_,Option<String>>(4),"proposal_head":row.get::<_,Option<String>>(5),
                "environment_operation":row.get::<_,Uuid>(6),"ownership_name":row.get::<_,String>(7),"backend":row.get::<_,String>(8)
            }
        });
        let digest = manifest_hash(&manifest)?;
        let result=tx.query_one("INSERT INTO fleet_diagnostic_retention(attempt_id,operation_id,epoch,resource_id,authorized_by,retain_hours,authorized_at,delete_after,manifest,manifest_sha256) VALUES($1,$2,$3,$4,$5,$6,$7::text::timestamptz,$8::text::timestamptz,$9,$10) RETURNING to_jsonb(fleet_diagnostic_retention)",&[&attempt,&operation,&epoch,&resource,&user,&retain_hours,&authorized_at,&delete_after,&manifest,&digest]).await?;
        let retained = serde_json::from_value(result.get::<_, Value>(0))?;
        event(&tx,run,Some(attempt),"diagnostic.retention_authorized",json!({"operation_id":operation,"resource_id":resource,"retain_hours":retain_hours,"delete_after":delete_after,"discard_uncollected":true})).await?;
        tx.commit().await?;
        Ok(retained)
    }
    /// Historical system identity, not an active lease, admits cleanup only for
    /// an already-authorized decision whose deadline PostgreSQL has observed.
    pub async fn due_retention(&self, a: &Attempt) -> Result<Option<RetainedDiagnostic>> {
        let mut c = self.pool.get().await?;
        let tx = c.transaction().await?;
        historical(&tx, a).await?;
        let row = due(&tx, a).await?;
        tx.commit().await?;
        Ok(row)
    }
    pub async fn record_retention_receipt(
        &self,
        a: &Attempt,
        receipt: &super::diagnostics::DiagnosticReceipt,
    ) -> Result<()> {
        let mut c = self.pool.get().await?;
        let tx = c.transaction().await?;
        historical(&tx, a).await?;
        let retained = due(&tx, a).await?.ok_or_else(|| {
            Error::Conflict("diagnostic retention is not due on a joined environment".into())
        })?;
        let suffix = format!(
            "/{}-{}/retention-{}.json",
            a.id, a.epoch, retained.operation_id
        );
        let digest = manifest_hash(&retained.manifest)?;
        if receipt.attempt_id() != a.id
            || receipt.epoch() != a.epoch
            || receipt.operation_id() != retained.operation_id
            || receipt.sha256() != digest
            || receipt.bytes() == 0
            || receipt.bytes() > 65536
            || receipt.bytes() != serde_json::to_vec(&retained.manifest)?.len() as u64
            || !receipt.path().starts_with('/')
            || !receipt.path().ends_with(&suffix)
            || receipt.path().chars().any(char::is_control)
        {
            return Err(Error::Conflict(
                "diagnostic receipt does not bind the retained manifest".into(),
            ));
        }
        let sealed = json!({"attempt_id":a.id,"operation_id":retained.operation_id,"epoch":a.epoch,"sha256":receipt.sha256(),"path":receipt.path(),"bytes":receipt.bytes()});
        if let Some(prior) = retained.receipt {
            if prior != sealed {
                return Err(Error::Conflict("diagnostic receipt is write-once".into()));
            }
            tx.commit().await?;
            return Ok(());
        }
        tx.execute("UPDATE fleet_diagnostic_retention SET receipt=$2 WHERE attempt_id=$1 AND receipt IS NULL",&[&a.id,&sealed]).await?;
        event(&tx, a.run, Some(a.id), "diagnostic.receipt", sealed).await?;
        tx.commit().await?;
        Ok(())
    }
}
fn manifest_hash(manifest: &Value) -> Result<String> {
    Ok(format!(
        "{:x}",
        Sha256::digest(serde_json::to_vec(manifest)?)
    ))
}
async fn historical(tx: &impl GenericClient, a: &Attempt) -> Result<()> {
    let found=tx.query_opt("SELECT r.id FROM fleet_runs r JOIN fleet_items i ON i.run_id=r.id JOIN fleet_attempts b ON b.item_id=i.id WHERE r.id=$1 AND i.id=$2 AND b.id=$3 AND b.epoch=$4 AND b.holder=$5 AND i.task_id=$6 AND i.paths=$7 FOR UPDATE OF r,b,i",&[&a.run,&a.item,&a.id,&a.epoch,&a.holder,&a.task,&a.paths]).await?;
    if found.is_none() {
        return Err(Error::Conflict(
            "diagnostic cleanup identity does not match historical attempt".into(),
        ));
    }
    Ok(())
}
async fn due(tx: &impl GenericClient, a: &Attempt) -> Result<Option<RetainedDiagnostic>> {
    let row=tx.query_opt("SELECT to_jsonb(d) FROM fleet_diagnostic_retention d JOIN fleet_environments e ON e.attempt_id=d.attempt_id JOIN fleet_attempts a ON a.id=d.attempt_id WHERE d.attempt_id=$1 AND d.epoch=$2 AND d.resource_id=e.resource_id AND e.joined AND e.state IN ('stopped','destroying','destroyed') AND a.state IN ('uncertain','failed','cancelled') AND a.receipt IS NULL AND d.delete_after<=clock_timestamp() FOR UPDATE OF d,e",&[&a.id,&a.epoch]).await?;
    row.map(|r| serde_json::from_value(r.get::<_, Value>(0)).map_err(Error::from))
        .transpose()
}

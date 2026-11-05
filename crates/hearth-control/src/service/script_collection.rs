//! Local operator access to bounded snapshot collection.
use serde_json::json;
use uuid::Uuid;

use super::{Control, Target};
use crate::audit::Outcome;
use crate::authz::Action;
use crate::hostrpc::{
    HostRpc,
    script_collection::{self, CollectionPage},
};
use crate::principal::Principal;
use crate::{Error, Result, registry};

impl<R: HostRpc> Control<R> {
    /// Collect one bounded page on an enrolled host, with a durable attempt audit.
    pub async fn collect_script_snapshots(
        &self,
        who: &Principal,
        name: &str,
        after: Option<&str>,
        limit: usize,
    ) -> Result<CollectionPage> {
        let action = Action::CollectScriptSnapshots;
        self.require(who, action, Target::default()).await?;
        let host = {
            let client = self.pool.get().await?;
            registry::host_by_name(&*client, name)
                .await?
                .ok_or_else(|| Error::NotFound(format!("no host {name}")))?
        };
        let target = Target {
            host: Some(host.id),
            ..Target::default()
        };
        let attempt = Uuid::new_v4();
        self.audit(
            who,
            action,
            Outcome::Ok,
            target,
            json!({"phase":"started", "attempt":attempt, "after":after, "limit":limit}),
        )
        .await?;
        let result =
            script_collection::collect_page(&self.pool, self.rpc(), &host, after, limit).await;
        let (outcome, detail) = match &result {
            Ok(page) => (
                Outcome::Ok,
                json!({"phase":"completed", "attempt":attempt, "examined":page.examined, "removed":page.removed, "next":page.next, "pending_more":page.pending_more}),
            ),
            Err(_) => (
                Outcome::Failed,
                json!({"phase":"failed", "attempt":attempt}),
            ),
        };
        self.audit(who, action, outcome, target, detail).await?;
        result
    }
}

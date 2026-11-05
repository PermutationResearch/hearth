//! Bounded, explicitly invoked collection of unreferenced host snapshots.
//! Durable claims remain in Postgres until the matching host removal succeeds.
use deadpool_postgres::Pool;
use serde::Deserialize;
use serde_json::json;

use crate::db::GenericClient;
use crate::hostrpc::HostRpc;
use crate::registry::Host;
use crate::{Error, Result};

const MAX_PAGE: usize = 128;

#[derive(Debug, PartialEq, Eq)]
pub struct CollectionPage {
    pub examined: usize,
    pub removed: usize,
    pub next: Option<String>,
    pub pending_more: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Inventory {
    digests: Vec<String>,
    next: Option<String>,
}

fn valid_hash(hash: &str) -> bool {
    hash.len() == 64
        && hash
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

async fn reserve(pool: &Pool, host: &Host, hash: &str) -> Result<Option<i64>> {
    let client = pool.get().await?;
    Ok(client
        .query_one(
            "SELECT reserve_script_snapshot_deletion($1,$2)",
            &[&host.id, &hash],
        )
        .await?
        .get(0))
}

async fn remove<R: HostRpc>(
    pool: &Pool,
    rpc: &R,
    host: &Host,
    hash: &str,
    generation: i64,
) -> Result<bool> {
    let generation_u64 = u64::try_from(generation)
        .ok()
        .filter(|value| *value > 0)
        .ok_or_else(|| Error::Internal("invalid snapshot deletion generation".into()))?;
    let reply = rpc.call(host, &json!({"op":"script_snapshot_remove_fenced", "sha256":hash, "generation":generation_u64})).await?;
    if reply != json!({}) {
        return Err(Error::Host(
            "invalid snapshot removal acknowledgement".into(),
        ));
    }
    let client = pool.get().await?;
    Ok(client
        .execute(
            "DELETE FROM script_snapshot_deletions WHERE id=$1 AND host_id=$2 AND sha256=$3",
            &[&generation, &host.id, &hash],
        )
        .await?
        == 1)
}

/// Recover up to `limit` outstanding deletions, then process one inventory page.
/// Host removal and the database rollout fence must be explicitly enabled.
pub async fn collect_page<R: HostRpc>(
    pool: &Pool,
    rpc: &R,
    host: &Host,
    after: Option<&str>,
    limit: usize,
) -> Result<CollectionPage> {
    if limit == 0 || limit > MAX_PAGE || after.is_some_and(|cursor| !valid_hash(cursor)) {
        return Err(Error::Invalid("invalid snapshot collection page".into()));
    }
    let pending: Vec<String> = {
        let client = pool.get().await?;
        let status = client.query_one("SELECT enabled, EXISTS (SELECT 1 FROM script_snapshot_references WHERE uncertain) FROM script_snapshot_gc_fence WHERE id=true", &[]).await?;
        if !status.get::<_, bool>(0) {
            return Err(Error::Conflict(
                "snapshot publication fence is not active".into(),
            ));
        }
        if status.get::<_, bool>(1) {
            return Err(Error::Conflict(
                "snapshot references contain unresolved entries".into(),
            ));
        }
        client.query("SELECT sha256 FROM script_snapshot_deletions WHERE host_id=$1 ORDER BY id LIMIT $2", &[&host.id, &((limit + 1) as i64)]).await?.iter().map(|row| row.get(0)).collect()
    };
    let pending_more = pending.len() > limit;
    let mut removed = 0;
    for hash in pending.into_iter().take(limit) {
        let Some(generation) = reserve(pool, host, &hash).await? else {
            return Err(Error::Conflict(
                "pending snapshot deletion became referenced".into(),
            ));
        };
        removed += usize::from(remove(pool, rpc, host, &hash, generation).await?);
    }
    let response = rpc
        .call(
            host,
            &json!({"op":"script_snapshot_inventory", "after":after, "limit":limit}),
        )
        .await?;
    let inventory: Inventory = serde_json::from_value(response)
        .map_err(|_| Error::Host("invalid snapshot inventory".into()))?;
    if inventory.digests.len() > limit
        || inventory
            .digests
            .iter()
            .any(|hash| !valid_hash(hash) || after.is_some_and(|cursor| hash.as_str() <= cursor))
        || inventory.digests.windows(2).any(|pair| pair[0] >= pair[1])
        || inventory.next.as_ref().is_some_and(|next| {
            inventory.digests.len() != limit || inventory.digests.last() != Some(next)
        })
    {
        return Err(Error::Host("invalid snapshot inventory page".into()));
    }
    for hash in &inventory.digests {
        if let Some(generation) = reserve(pool, host, hash).await? {
            removed += usize::from(remove(pool, rpc, host, hash, generation).await?);
        }
    }
    Ok(CollectionPage {
        examined: inventory.digests.len(),
        removed,
        next: inventory.next,
        pending_more,
    })
}

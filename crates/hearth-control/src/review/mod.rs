//! Anchored workspace feedback stored in the existing thread journal.
pub mod anchors;
pub mod http;
mod types;
pub use types::{Anchor, Comment, Context, NewComment, Placement, Review, Side, Source, Status};

use crate::db::GenericClient;
use crate::{Result, tasks};
use serde_json::{Value, json};
use uuid::Uuid;

/// Recent review links for a task on this machine/team; no task state is changed.
///
/// At most 100 links are returned. Each link labels this recent window and whether
/// older links were omitted. Unavailable source content never exposes its path.
pub async fn task_review_links(
    client: &impl GenericClient,
    scope: tasks::Scope,
    task_id: i64,
) -> Result<Vec<Value>> {
    require_task_scope(client, scope, task_id).await?;
    let rows = client.query(
        "SELECT t.id, t.title, e.payload, r.payload,
                s.seq, s.payload, (SELECT max(seq) FROM thread_events WHERE thread_id=t.id AND kind='changes.snapshot')
           FROM thread_events e JOIN threads t ON t.id=e.thread_id
           LEFT JOIN LATERAL (SELECT payload FROM thread_events WHERE thread_id=t.id AND kind='review.resolved'
                              AND payload->>'id'=e.payload->>'id' ORDER BY seq DESC LIMIT 1) r ON true
           LEFT JOIN thread_events s ON s.thread_id=t.id AND s.kind='changes.snapshot'
                AND s.seq::text=e.payload->'anchor'->>'snapshot_seq'
          WHERE t.machine_id=$1 AND t.team_id=$2 AND e.kind='review.comment' AND e.payload->'task_id'=$3
          ORDER BY e.at DESC, t.id, e.seq DESC LIMIT 101",
        &[&scope.machine, &scope.team, &json!(task_id)],
    ).await?;
    let truncated = rows.len() > 100;
    let mut links = Vec::new();
    for row in rows.into_iter().take(100) {
        let payload: Value = row.get(2);
        let Ok(comment) = serde_json::from_value::<NewComment>(payload) else {
            continue;
        };
        let snapshot_seq: Option<i64> = row.get(4);
        let visible: Option<Value> = row.get(5);
        let latest: Option<i64> = row.get(6);
        let available = visible
            .as_ref()
            .is_some_and(|p| anchors::validate_anchor(p, &comment.anchor).is_ok())
            && snapshot_seq == Some(comment.anchor.snapshot_seq);
        let placement = if !available {
            Placement::Unavailable
        } else if latest == snapshot_seq {
            Placement::Placed
        } else {
            Placement::Stale
        };
        let resolved: Option<Value> = row.get(3);
        links.push(json!({"thread_id":row.get::<_,Uuid>(0),"thread_title":row.get::<_,String>(1),
            "snapshot_seq":comment.anchor.snapshot_seq,"comment_id":comment.id,
            "path":if available {Some(comment.anchor.path)} else {None},
            "status":if resolved.as_ref().and_then(|p|p["resolved"].as_bool()).unwrap_or(false) {"resolved"} else {"open"},
            "placement":placement,"window":"recent","limit":100,"truncated":truncated}));
    }
    Ok(links)
}

/// Check both dimensions because the existing task reader only constrains machine ID.
pub(crate) async fn require_task_scope(
    client: &impl GenericClient,
    scope: tasks::Scope,
    task_id: i64,
) -> Result<()> {
    tasks::show(client, scope, task_id).await?;
    let matches: bool = client.query_one("SELECT EXISTS(SELECT 1 FROM machine_tasks WHERE id=$1 AND machine_id=$2 AND team_id=$3)", &[&task_id,&scope.machine,&scope.team]).await?.get(0);
    if !matches {
        return Err(crate::Error::NotFound(format!(
            "no task #{task_id} on this machine/team"
        )));
    }
    Ok(())
}

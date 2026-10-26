//! Journal persistence and authorization for captured workspace feedback.
use super::{Live, Threads, journal};
use crate::authz::Action;
use crate::db::GenericClient;
use crate::hostrpc::HostRpc;
use crate::principal::Principal;
use crate::review::{Comment, Context, NewComment, Placement, Review, Source, Status, anchors};
use crate::service::Control;
use crate::{Error, Result, tasks};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

/// Recent comments are bounded independently of the size of the conversation.
const COMMENT_LIMIT: i64 = 100;
/// At most twenty selections can be added to a single controlled composer draft.
const CONTEXT_LIMIT: usize = 20;
const CONTEXT_BYTES: usize = 64_000;

struct Record {
    comment: NewComment,
    created_by: Option<Uuid>,
    at: i64,
    resolved: bool,
}

impl Threads {
    /// Read the recent review and an explicitly selected or latest visible source.
    pub async fn review<R: HostRpc>(
        &self,
        control: &Control<R>,
        who: &Principal,
        id: Uuid,
        source_seq: Option<i64>,
    ) -> Result<Review> {
        self.authorized(control, who, id, Action::ViewThread)
            .await?;
        if source_seq.is_some_and(|s| s <= 0) {
            return Err(Error::Invalid("source_seq must be positive".into()));
        }
        let mut client = self.inner.pool.get().await?;
        let tx = client.transaction().await?;
        let rows = recent(&tx, id).await?;
        let truncated = rows.len() > COMMENT_LIMIT as usize;
        let records: Vec<Record> = rows
            .into_iter()
            .take(COMMENT_LIMIT as usize)
            .filter_map(decode)
            .collect();
        let seqs: Vec<i64> = records
            .iter()
            .map(|r| r.comment.anchor.snapshot_seq)
            .chain(source_seq)
            .collect();
        let (sources, current) = sources(&tx, id, &seqs).await?;
        let selected = source_seq
            .or(current)
            .and_then(|s| sources.get(&s))
            .cloned();
        let result = Review {
            source: selected,
            current_source_seq: current,
            comments: records
                .into_iter()
                .map(|r| project(r, &sources, current))
                .collect(),
            truncated,
        };
        tx.commit().await?;
        Ok(result)
    }

    /// Append a comment atomically under the normal journal locks, or return its unchanged retry.
    pub async fn review_comment<R: HostRpc>(
        &self,
        control: &Control<R>,
        who: &Principal,
        id: Uuid,
        new: NewComment,
    ) -> Result<Comment> {
        let thread = self
            .authorized(control, who, id, Action::RefreshChanges)
            .await?;
        let author = who
            .user_id()
            .ok_or_else(|| Error::Denied("review comments require a signed-in person".into()))?;
        if new.body.trim().is_empty() || new.body.chars().count() > 1000 || new.body.contains('\0')
        {
            return Err(Error::Invalid(
                "a review comment has 1 to 1,000 characters and no NUL".into(),
            ));
        }
        let mut client = self.inner.pool.get().await?;
        let tx = client.transaction().await?;
        journal::lock(&tx, id).await?;
        if let Some(row) = record(&tx, id, new.id).await? {
            let existing = decode(row)
                .ok_or_else(|| Error::Conflict("the review comment is unavailable".into()))?;
            if existing.comment != new || existing.created_by != Some(author) {
                return Err(Error::Conflict(
                    "review comment id already has different content or author".into(),
                ));
            }
            let (sources, current) = sources(&tx, id, &[new.anchor.snapshot_seq]).await?;
            let result = project(existing, &sources, current);
            tx.commit().await?;
            return Ok(result);
        }
        let (sources, current) = sources(&tx, id, &[new.anchor.snapshot_seq]).await?;
        if current != Some(new.anchor.snapshot_seq) {
            return Err(Error::Conflict(
                "review source is stale; refresh changes before commenting".into(),
            ));
        }
        let source = sources
            .get(&new.anchor.snapshot_seq)
            .ok_or_else(|| Error::Conflict("review source is unavailable".into()))?;
        anchors::validate_anchor(&source.payload, &new.anchor)?;
        if let Some(task_id) = new.task_id {
            crate::review::require_task_scope(
                &tx,
                tasks::Scope {
                    machine: thread.machine_id,
                    team: thread.team_id,
                },
                task_id,
            )
            .await?;
        }
        let event =
            journal::insert_event(&tx, id, who, "review.comment", serde_json::to_value(&new)?)
                .await?;
        let result = project(
            Record {
                comment: new,
                created_by: Some(author),
                at: event.at_unix,
                resolved: false,
            },
            &sources,
            current,
        );
        tx.commit().await?;
        self.publish(id, Live::Event(event));
        Ok(result)
    }

    /// Resolve or reopen a comment as its author or thread starter with current editor access.
    pub async fn review_resolve<R: HostRpc>(
        &self,
        control: &Control<R>,
        who: &Principal,
        id: Uuid,
        comment: Uuid,
        resolved: bool,
    ) -> Result<Comment> {
        let thread = self
            .authorized(control, who, id, Action::RefreshChanges)
            .await?;
        let user = who
            .user_id()
            .ok_or_else(|| Error::Denied("review resolution requires a signed-in person".into()))?;
        let mut client = self.inner.pool.get().await?;
        let tx = client.transaction().await?;
        journal::lock(&tx, id).await?;
        let mut existing = record(&tx, id, comment)
            .await?
            .and_then(decode)
            .ok_or_else(|| Error::NotFound("review comment is unavailable".into()))?;
        if existing.created_by != Some(user) && thread.started_by != user {
            return Err(Error::Denied(
                "only the review author or thread starter may resolve it".into(),
            ));
        }
        let event = if existing.resolved == resolved {
            None
        } else {
            Some(
                journal::insert_event(
                    &tx,
                    id,
                    who,
                    "review.resolved",
                    json!({"id":comment,"resolved":resolved}),
                )
                .await?,
            )
        };
        existing.resolved = resolved;
        let (sources, current) = sources(&tx, id, &[existing.comment.anchor.snapshot_seq]).await?;
        let result = project(existing, &sources, current);
        tx.commit().await?;
        if let Some(event) = event {
            self.publish(id, Live::Event(event));
        }
        Ok(result)
    }

    /// Build an unsent bounded draft from selected open comments on the latest visible source.
    pub async fn review_context<R: HostRpc>(
        &self,
        control: &Control<R>,
        who: &Principal,
        id: Uuid,
        ids: Vec<Uuid>,
    ) -> Result<Context> {
        self.authorized(control, who, id, Action::ViewThread)
            .await?;
        let unique: HashSet<_> = ids.iter().collect();
        if ids.is_empty() || ids.len() > CONTEXT_LIMIT || unique.len() != ids.len() {
            return Err(Error::Invalid(
                "select 1 to 20 distinct review comments".into(),
            ));
        }
        let mut client = self.inner.pool.get().await?;
        let tx = client.transaction().await?;
        journal::lock(&tx, id).await?;
        let mut records = Vec::new();
        for comment in ids {
            records.push(
                record(&tx, id, comment)
                    .await?
                    .and_then(decode)
                    .ok_or_else(|| {
                        Error::Conflict("a selected review comment is unavailable".into())
                    })?,
            );
        }
        let seqs: Vec<_> = records
            .iter()
            .map(|r| r.comment.anchor.snapshot_seq)
            .collect();
        let (sources, current) = sources(&tx, id, &seqs).await?;
        let comments: Vec<_> = records
            .into_iter()
            .map(|r| project(r, &sources, current))
            .collect();
        let mut text = String::from(
            "Address these workspace review comments. Verify the source and make the requested changes.\n",
        );
        for comment in &comments {
            if comment.status != Status::Open || comment.placement != Placement::Placed {
                return Err(Error::Conflict(
                    "selected review comments must be open and placed on the latest visible source"
                        .into(),
                ));
            }
            let anchor = comment
                .anchor
                .as_ref()
                .ok_or_else(|| Error::Conflict("review source is unavailable".into()))?;
            let body = comment
                .body
                .as_ref()
                .ok_or_else(|| Error::Conflict("review comment is unavailable".into()))?;
            text.push_str(&format!(
                "\nReview {}\n{}\nComment: {}\n",
                comment.id,
                serde_json::to_string(anchor)?,
                serde_json::to_string(body)?
            ));
            if text.len() > CONTEXT_BYTES {
                return Err(Error::Invalid(
                    "selected review context exceeds 64,000 bytes; select fewer comments".into(),
                ));
            }
        }
        tx.commit().await?;
        Ok(Context {
            text,
            comments,
            truncated: false,
        })
    }
}

async fn recent(client: &impl GenericClient, thread: Uuid) -> Result<Vec<tokio_postgres::Row>> {
    Ok(client.query(
        "SELECT e.payload, e.actor_user, extract(epoch FROM e.at)::bigint,
                (SELECT payload FROM thread_events WHERE thread_id=$1 AND kind='review.resolved'
                  AND payload->>'id'=e.payload->>'id' ORDER BY seq DESC LIMIT 1)
           FROM thread_events e WHERE e.thread_id=$1 AND e.kind='review.comment' ORDER BY e.seq DESC LIMIT $2",
        &[&thread, &(COMMENT_LIMIT+1)],
    ).await?)
}
async fn record(
    client: &impl GenericClient,
    thread: Uuid,
    comment: Uuid,
) -> Result<Option<tokio_postgres::Row>> {
    Ok(client.query_opt(
        "SELECT e.payload, e.actor_user, extract(epoch FROM e.at)::bigint,
                (SELECT payload FROM thread_events WHERE thread_id=$1 AND kind='review.resolved'
                  AND payload->>'id'=$2 ORDER BY seq DESC LIMIT 1)
           FROM thread_events e WHERE e.thread_id=$1 AND e.kind='review.comment' AND e.payload->>'id'=$2 ORDER BY e.seq LIMIT 1",
        &[&thread, &comment.to_string()],
    ).await?)
}
fn decode(row: tokio_postgres::Row) -> Option<Record> {
    let comment = serde_json::from_value(row.get(0)).ok()?;
    let resolution: Option<Value> = row.get(3);
    Some(Record {
        comment,
        created_by: row.get(1),
        at: row.get(2),
        resolved: resolution
            .as_ref()
            .and_then(|r| r["resolved"].as_bool())
            .unwrap_or(false),
    })
}
async fn sources(
    client: &impl GenericClient,
    thread: Uuid,
    seqs: &[i64],
) -> Result<(HashMap<i64, Source>, Option<i64>)> {
    let rows = client.query(
        "SELECT seq, payload FROM thread_events WHERE thread_id=$1 AND kind='changes.snapshot'
          AND (seq=ANY($2) OR seq=(SELECT max(seq) FROM thread_events WHERE thread_id=$1 AND kind='changes.snapshot'))
          ORDER BY seq",
        &[&thread, &seqs],
    ).await?;
    let mut sources = HashMap::new();
    let mut current = None;
    for row in rows {
        let seq: i64 = row.get(0);
        let payload: Value = row.get(1);
        current = Some(current.map_or(seq, |c: i64| c.max(seq)));
        sources.insert(
            seq,
            Source {
                seq,
                sha256: anchors::source_sha256(&payload)?,
                payload,
            },
        );
    }
    Ok((sources, current))
}
fn project(record: Record, sources: &HashMap<i64, Source>, current: Option<i64>) -> Comment {
    let anchor = &record.comment.anchor;
    let available = sources
        .get(&anchor.snapshot_seq)
        .is_some_and(|s| anchors::validate_anchor(&s.payload, anchor).is_ok());
    let placement = if !available {
        Placement::Unavailable
    } else if current == Some(anchor.snapshot_seq) {
        Placement::Placed
    } else {
        Placement::Stale
    };
    Comment {
        id: record.comment.id,
        anchor: available.then_some(record.comment.anchor),
        body: available.then_some(record.comment.body),
        task_id: record.comment.task_id,
        status: if record.resolved {
            Status::Resolved
        } else {
            Status::Open
        },
        created_by: record.created_by,
        at: record.at,
        placement,
    }
}

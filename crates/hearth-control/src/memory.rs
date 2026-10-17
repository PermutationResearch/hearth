//! The OptChat store: a thread's memory log, its insert-only summary nodes
//! and its view, in Postgres (migration 0006). The tree itself is
//! `hearth-optchat`; this loads and saves it, and never re-folds the view.

use std::collections::HashMap;

use hearth_optchat::{
    Limits, LogEntry, MessageKind, Node, NodeSource, Part, ResolvedNode, Tree, ViewState,
};
use serde_json::{Value, json};
use tokio_postgres::GenericClient;
use uuid::Uuid;

use crate::{Error, Result};

/// The thread's tree as stored. Message text is loaded only for leaves that
/// still need a summary; the rest is known by its size.
pub async fn load(client: &impl GenericClient, thread: Uuid, limits: Limits) -> Result<Tree> {
    let rows = client
        .query(
            "SELECT l.seq, l.kind, octet_length(l.text), l.at,
                    CASE WHEN n.thread_id IS NULL THEN l.text END
               FROM thread_memory_log l
               LEFT JOIN thread_memory_nodes n
                 ON n.thread_id = l.thread_id AND n.level = 0 AND n.idx = l.seq
              WHERE l.thread_id = $1
              ORDER BY l.seq",
            &[&thread],
        )
        .await?;
    let mut log = Vec::with_capacity(rows.len());
    for row in &rows {
        let kind = kind(row.get(1))?;
        let text_bytes: i32 = row.get(2);
        log.push(LogEntry {
            kind,
            bytes: kind.tag().len() + 2 + text_bytes as usize,
            at: row.get(3),
            text: row.get(4),
        });
    }
    let nodes = client
        .query(
            "SELECT level, idx, text, oldest_at FROM thread_memory_nodes WHERE thread_id = $1",
            &[&thread],
        )
        .await?
        .iter()
        .map(|row| {
            let level: i32 = row.get(0);
            (
                Part {
                    level: level as u32,
                    index: row.get::<_, i64>(1) as u64,
                },
                Node {
                    text: row.get(2),
                    oldest_at: row.get(3),
                },
            )
        })
        .collect::<HashMap<_, _>>();
    let state = match client
        .query_opt(
            "SELECT parts, target FROM thread_memory_view WHERE thread_id = $1",
            &[&thread],
        )
        .await?
    {
        Some(row) => ViewState {
            parts: parts_from_json(&row.get::<_, Value>(0))?,
            target: row.get::<_, Option<i32>>(1).map(|t| t as usize),
        },
        None => ViewState {
            parts: Vec::new(),
            target: None,
        },
    };
    Tree::restore(log, nodes, state, limits)
        .map_err(|e| Error::Internal(format!("thread {thread} memory: {e}")))
}

/// Append messages to the log and the tree, and store the new view.
pub async fn append(
    client: &impl GenericClient,
    thread: Uuid,
    tree: &mut Tree,
    entries: Vec<LogEntry>,
) -> Result<()> {
    for entry in entries {
        let seq = tree.len() as i64;
        client
            .execute(
                "INSERT INTO thread_memory_log (thread_id, seq, kind, text, at)
                 VALUES ($1, $2, $3, $4, $5)",
                &[
                    &thread,
                    &seq,
                    &entry.kind.tag(),
                    &entry.text.as_deref().unwrap_or_default(),
                    &entry.at,
                ],
            )
            .await?;
        tree.push(entry);
    }
    save_view(client, thread, tree).await
}

/// Store a resolved node. Nodes are insert-only; one built twice keeps the
/// first.
pub async fn save_node(
    client: &impl GenericClient,
    thread: Uuid,
    resolved: &ResolvedNode,
) -> Result<()> {
    client
        .execute(
            "INSERT INTO thread_memory_nodes (thread_id, level, idx, text, oldest_at, source)
             VALUES ($1, $2, $3, $4, $5, $6) ON CONFLICT DO NOTHING",
            &[
                &thread,
                &(resolved.part.level as i32),
                &(resolved.part.index as i64),
                &resolved.node.text,
                &resolved.node.oldest_at,
                &source(resolved.source),
            ],
        )
        .await?;
    Ok(())
}

pub async fn save_view(client: &impl GenericClient, thread: Uuid, tree: &Tree) -> Result<()> {
    let state = tree.state();
    let parts = parts_to_json(&state.parts);
    let target = state.target.map(|t| t as i32);
    client
        .execute(
            "INSERT INTO thread_memory_view (thread_id, parts, target) VALUES ($1, $2, $3)
             ON CONFLICT (thread_id) DO UPDATE
               SET parts = EXCLUDED.parts, target = EXCLUDED.target, updated_at = clock_timestamp()",
            &[&thread, &parts, &target],
        )
        .await?;
    Ok(())
}

/// The stored text of message `seq`, for `zoom(seq, 1)`.
pub async fn message(
    client: &impl GenericClient,
    thread: Uuid,
    seq: u64,
) -> Result<Option<String>> {
    Ok(client
        .query_opt(
            "SELECT kind || ': ' || text FROM thread_memory_log WHERE thread_id = $1 AND seq = $2",
            &[&thread, &(seq as i64)],
        )
        .await?
        .map(|row| row.get(0)))
}

pub fn parts_to_json(parts: &[Part]) -> Value {
    json!(
        parts
            .iter()
            .map(|p| [p.level as u64, p.index])
            .collect::<Vec<_>>()
    )
}

fn parts_from_json(value: &Value) -> Result<Vec<Part>> {
    value
        .as_array()
        .ok_or_else(|| Error::Internal("stored view is not a list".into()))?
        .iter()
        .map(|pair| {
            Some(Part {
                level: u32::try_from(pair.get(0)?.as_u64()?).ok()?,
                index: pair.get(1)?.as_u64()?,
            })
        })
        .collect::<Option<Vec<_>>>()
        .ok_or_else(|| Error::Internal("stored view has a malformed line".into()))
}

fn kind(tag: &str) -> Result<MessageKind> {
    MessageKind::from_tag(tag).ok_or_else(|| Error::Internal(format!("unknown memory kind {tag}")))
}

fn source(source: NodeSource) -> &'static str {
    source.tag()
}

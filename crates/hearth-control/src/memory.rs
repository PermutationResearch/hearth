//! The OptChat store: a thread's memory log, its insert-only summary nodes
//! and its view, in Postgres (migration 0006). The tree itself is
//! `hearth-optchat`; this loads and saves it, and never re-folds the view.

use std::collections::HashMap;

use hearth_optchat::{
    Limits, LogEntry, MessageKind, Node, NodeSource, Part, ResolvedNode, Tree, ViewState, prompts,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio_postgres::GenericClient;
use uuid::Uuid;

use crate::{Error, Result};

/// The thread's tree as stored. Message text is loaded only for leaves that
/// still need a summary; the rest is known by its size.
pub async fn load(client: &impl GenericClient, thread: Uuid, limits: Limits) -> Result<Tree> {
    // One SQL statement owns one PostgreSQL snapshot, including for callers
    // using a plain client or a READ COMMITTED transaction. Separate SELECTs
    // can combine an old log with a concurrently committed view or nodes.
    let rows = client
        .query(
            "SELECT 0 AS record, l.seq, l.kind, octet_length(l.text) AS bytes, l.at,
                    CASE WHEN n.thread_id IS NULL THEN l.text END AS text,
                    NULL::integer AS level, NULL::bigint AS idx,
                    NULL::jsonb AS parts, NULL::integer AS target
               FROM thread_memory_log l
               LEFT JOIN thread_memory_nodes n
                 ON n.thread_id = l.thread_id AND n.level = 0 AND n.idx = l.seq
              WHERE l.thread_id = $1
              UNION ALL
             SELECT 1, NULL, NULL, NULL, oldest_at, text, level, idx, NULL, NULL
               FROM thread_memory_nodes WHERE thread_id = $1
              UNION ALL
             SELECT 2, NULL, NULL, NULL, NULL, NULL, NULL, NULL, parts, target
               FROM thread_memory_view WHERE thread_id = $1
              ORDER BY record, seq",
            &[&thread],
        )
        .await?;
    let mut log = Vec::new();
    let mut nodes = HashMap::new();
    let mut state = ViewState {
        parts: Vec::new(),
        target: None,
    };
    for row in &rows {
        match row.get::<_, i32>(0) {
            0 => {
                let kind = kind(row.get(2))?;
                let text_bytes: i32 = row.get(3);
                log.push(LogEntry {
                    kind,
                    bytes: kind.tag().len() + 2 + text_bytes as usize,
                    at: row.get(4),
                    text: row.get(5),
                });
            }
            1 => {
                let level: i32 = row.get(6);
                nodes.insert(
                    Part {
                        level: level as u32,
                        index: row.get::<_, i64>(7) as u64,
                    },
                    Node {
                        text: row.get(5),
                        oldest_at: row.get(4),
                    },
                );
            }
            2 => {
                state = ViewState {
                    parts: parts_from_json(&row.get::<_, Value>(8))?,
                    target: row.get::<_, Option<i32>>(9).map(|t| t as usize),
                };
            }
            _ => return Err(Error::Internal("unexpected memory record".into())),
        }
    }
    Tree::restore(log, nodes, state, limits)
        .map_err(|e| Error::Internal(format!("thread {thread} memory: {e}")))
}

/// The view a turn recorded (`view_parts`), with its lines as they read now
/// and the log they tile. Lines are insert-only, so this is the view the turn
/// rendered unless a redaction has changed one of them.
pub async fn load_view(
    client: &impl GenericClient,
    thread: Uuid,
    parts: &[Part],
    limits: Limits,
) -> Result<Tree> {
    let end = parts.last().map_or(0, |part| part.end()) as i64;
    let levels: Vec<i32> = parts.iter().map(|p| p.level as i32).collect();
    let indexes: Vec<i64> = parts.iter().map(|p| p.index as i64).collect();
    let rows = client
        .query(
            "SELECT 0 AS record, l.seq, l.kind, octet_length(l.text) AS bytes, l.at,
                    NULL::text AS text, NULL::integer AS level, NULL::bigint AS idx
               FROM thread_memory_log l
              WHERE l.thread_id = $1 AND l.seq < $2
              UNION ALL
             SELECT 1, NULL, NULL, NULL, n.oldest_at, n.text, n.level, n.idx
               FROM thread_memory_nodes n
               JOIN unnest($3::integer[], $4::bigint[]) AS p(level, idx)
                 ON n.level = p.level AND n.idx = p.idx
              WHERE n.thread_id = $1
              ORDER BY record, seq",
            &[&thread, &end, &levels, &indexes],
        )
        .await?;
    let mut log = Vec::new();
    let mut nodes = HashMap::new();
    for row in &rows {
        if row.get::<_, i32>(0) == 0 {
            let kind = kind(row.get(2))?;
            let text_bytes: i32 = row.get(3);
            log.push(LogEntry {
                kind,
                bytes: kind.tag().len() + 2 + text_bytes as usize,
                at: row.get(4),
                text: None,
            });
        } else {
            nodes.insert(
                Part {
                    level: row.get::<_, i32>(6) as u32,
                    index: row.get::<_, i64>(7) as u64,
                },
                Node {
                    text: row.get(5),
                    oldest_at: row.get(4),
                },
            );
        }
    }
    let state = ViewState {
        parts: parts.to_vec(),
        target: None,
    };
    Tree::restore(log, nodes, state, limits)
        .map_err(|e| Error::Internal(format!("thread {thread} recorded view: {e}")))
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

/// Store a resolved node with its provenance: the digest of its sources and
/// line ([`node_digest`]), the model call that made it, if one did, and for a
/// compressor's line the prompts it ran under. Nodes are insert-only; one
/// built twice keeps the first.
pub async fn save_node(
    client: &impl GenericClient,
    thread: Uuid,
    tree: &Tree,
    resolved: &ResolvedNode,
    model_call: Option<i64>,
) -> Result<()> {
    let part = resolved.part;
    let sources = tree.sources(part).ok_or_else(|| {
        Error::Internal(format!(
            "thread {thread} memory: no sources for the summary at {}:{}",
            part.level, part.index
        ))
    })?;
    let digest = node_digest(part, sources, &resolved.node.text);
    let prompt = (resolved.source == NodeSource::Compressor).then(compressor_prompt_digest);
    client
        .execute(
            "INSERT INTO thread_memory_nodes
                    (thread_id, level, idx, text, oldest_at, source, digest, model_call, prompt_sha256)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9) ON CONFLICT DO NOTHING",
            &[
                &thread,
                &(part.level as i32),
                &(part.index as i64),
                &resolved.node.text,
                &resolved.node.oldest_at,
                &source(resolved.source),
                &digest,
                &model_call,
                &prompt,
            ],
        )
        .await?;
    Ok(())
}

/// The digest a summary is stored with: its place, what it was made from
/// ([`Tree::sources`]) and its line, each length-prefixed.
pub fn node_digest(part: Part, sources: [&str; 2], line: &str) -> String {
    let mut hash = Sha256::new();
    hash.update(b"hearth-optchat-node/1");
    hash.update(u64::from(part.level).to_be_bytes());
    hash.update(part.index.to_be_bytes());
    for text in sources.into_iter().chain([line]) {
        hash.update((text.len() as u64).to_be_bytes());
        hash.update(text.as_bytes());
    }
    hex(&hash.finalize())
}

/// The digest of the compressor's prompts: its system text and both step
/// templates.
pub fn compressor_prompt_digest() -> String {
    let mut hash = Sha256::new();
    for text in [
        prompts::COMPACT.to_owned(),
        prompts::compress_step("{kind}", "{text}"),
        prompts::merge_step("{left}", "{right}"),
    ] {
        hash.update((text.len() as u64).to_be_bytes());
        hash.update(text.as_bytes());
    }
    hex(&hash.finalize())
}

/// The digest of a memory log, as a successor records what it copied: each
/// message's kind, text and time, in order, length-prefixed.
pub fn log_digest<'a>(entries: impl Iterator<Item = (&'a str, &'a str, i64)>) -> String {
    let mut hash = Sha256::new();
    hash.update(b"hearth-memory-log/1");
    for (kind, text, at) in entries {
        for part in [kind, text] {
            hash.update((part.len() as u64).to_be_bytes());
            hash.update(part.as_bytes());
        }
        hash.update(at.to_be_bytes());
    }
    hex(&hash.finalize())
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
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

pub(crate) fn parts_from_json(value: &Value) -> Result<Vec<Part>> {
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

//! Historical redaction of journals and memory together (slice 3,
//! docs/plans/historical-redaction.md).
//!
//! A thread's memory log is what its journal implies ([`implied_entries`]),
//! and a successor's starts with what its predecessor's held. So the threads
//! one memory passes through are redacted together, in one transaction that
//! holds their locks:
//!
//! 1. Their journals, event by event (`redact_thread_event`).
//! 2. Each memory message that held what the journal implied is made again
//!    from the redacted journal, so no piece of a secret cut off at a memory
//!    cap survives, then redacted by the profile once more: a secret only the
//!    joined text shows. A message that did not match the journal is
//!    scanned on its own and stays reported by `memory_check`.
//! 3. Summaries are redacted. A summary whose digest held gets one over its
//!    redacted sources; one whose digest did not hold keeps it.
//!
//! Each change is a recorded redaction (`redact_stored`), and
//! `memory_check` accepts a message that holds what the journal implies,
//! redacted by each profile its records name.

use super::memory_check::{Redactions, Stored, implied_entries, matches, stored_log};
use super::*;
use crate::redaction::rules::Matcher;
use crate::redaction::scan::{self as scan, Fence, Report};
use crate::redaction::stores::{self, Written};

/// Why the transaction was given up: the scan is done again later.
enum Abort {
    Stale,
    Busy(Uuid),
}

/// The threads `thread`'s memory passes through: its first predecessor, then
/// each successor, parents before children.
async fn component(client: &impl GenericClient, thread: Uuid) -> Result<Vec<Uuid>> {
    let rows = client
        .query(
            "WITH RECURSIVE up AS (
                 SELECT id, predecessor_thread_id, 0 AS depth FROM threads WHERE id = $1
                 UNION ALL
                 SELECT t.id, t.predecessor_thread_id, up.depth + 1
                   FROM threads t JOIN up ON t.id = up.predecessor_thread_id
                  WHERE up.depth < 64
             ), root AS (
                 SELECT id FROM up ORDER BY depth DESC LIMIT 1
             ), down AS (
                 SELECT id, 0 AS depth FROM root
                 UNION ALL
                 SELECT t.id, down.depth + 1
                   FROM threads t JOIN down ON t.predecessor_thread_id = down.id
                  WHERE down.depth < 64
             )
             SELECT id FROM down ORDER BY depth, id",
            &[&thread],
        )
        .await?;
    if rows.is_empty() {
        return Err(Error::NotFound(format!("no thread {thread}")));
    }
    Ok(rows.iter().map(|row| row.get(0)).collect())
}

async fn busy(client: &impl GenericClient, chain: &[Uuid]) -> Result<Vec<Uuid>> {
    Ok(client
        .query(
            "SELECT id FROM threads WHERE id = ANY($1) AND state IN ('running', 'waiting_approval')",
            &[&chain],
        )
        .await?
        .iter()
        .map(|row| row.get(0))
        .collect())
}

/// Per table, how many journal events, memory messages and summaries the
/// threads hold, and how many still match `profile`'s receipt.
async fn receipts_held(
    client: &impl GenericClient,
    profile: Uuid,
    chain: &[Uuid],
) -> Result<Vec<(String, u64, u64)>> {
    Ok(client
        .query(
            "SELECT t, count(*), count(*) FILTER (WHERE fresh) FROM (
                 SELECT 'thread_events' AS t,
                        coalesce(r.sha256 = sha256(convert_to(e.payload::text, 'UTF8')), false) AS fresh
                   FROM thread_events e
                   LEFT JOIN redaction_receipts r
                     ON r.table_name = 'thread_events' AND r.profile_id = $2
                    AND r.key = jsonb_build_object('thread_id', e.thread_id, 'seq', e.seq)
                  WHERE e.thread_id = ANY($1)
                 UNION ALL
                 SELECT 'thread_memory_log',
                        coalesce(r.sha256 = sha256(convert_to(
                            jsonb_build_object('text', l.text)::text, 'UTF8')), false)
                   FROM thread_memory_log l
                   LEFT JOIN redaction_receipts r
                     ON r.table_name = 'thread_memory_log' AND r.profile_id = $2
                    AND r.key = jsonb_build_object('thread_id', l.thread_id, 'seq', l.seq)
                  WHERE l.thread_id = ANY($1)
                 UNION ALL
                 SELECT 'thread_memory_nodes',
                        coalesce(r.sha256 = sha256(convert_to(
                            jsonb_build_object('text', n.text, 'digest', n.digest)::text, 'UTF8')), false)
                   FROM thread_memory_nodes n
                   LEFT JOIN redaction_receipts r
                     ON r.table_name = 'thread_memory_nodes' AND r.profile_id = $2
                    AND r.key = jsonb_build_object('thread_id', n.thread_id, 'level', n.level, 'idx', n.idx)
                  WHERE n.thread_id = ANY($1)
             ) x GROUP BY t",
            &[&chain, &profile],
        )
        .await?
        .iter()
        .map(|row| {
            (
                row.get(0),
                row.get::<_, i64>(1) as u64,
                row.get::<_, i64>(2) as u64,
            )
        })
        .collect())
}

/// The journal heads observed for a redaction component, including empty threads.
async fn journal_heads(client: &impl GenericClient, chain: &[Uuid]) -> Result<Vec<(Uuid, i64)>> {
    Ok(client.query(
        "SELECT ids.id, coalesce(max(e.seq), 0) FROM unnest($1::uuid[]) AS ids(id) LEFT JOIN thread_events e ON e.thread_id=ids.id GROUP BY ids.id ORDER BY ids.id",
        &[&chain],
    ).await?.iter().map(|row| (row.get(0), row.get(1))).collect())
}

/// A journal event as read for the scan.
struct Event {
    thread: Uuid,
    seq: i64,
    key: Value,
    digest: [u8; 32],
    /// The redacted payload and what was found, when the scan changed it.
    change: Option<(Value, scan::Counts)>,
}

/// Redact the journals and memory of every thread `thread`'s memory passes
/// through, in one transaction. Returns those threads. A running thread (or
/// one waiting for an approval) leaves all of them for later (`busy`); a
/// change made meanwhile leaves them for the next scan (`stale`). With a
/// fence, the transaction holds it from its start, or writes nothing
/// (`fenced`).
pub(crate) async fn redact_chain(
    client: &mut deadpool_postgres::ClientWrapper,
    profile: Uuid,
    matcher: &Matcher,
    run: Uuid,
    fence: Option<&Fence>,
    thread: Uuid,
    report: &mut Report,
) -> Result<Vec<Uuid>> {
    let chain = component(&*client, thread).await?;
    let waiting = busy(&*client, &chain).await?;
    if !waiting.is_empty() {
        report.busy.extend(waiting);
        return Ok(chain);
    }
    // Capture heads before the receipt check as well as the scan: even a
    // fully receipted chain can gain a new event while receipts are read.
    let scanned_heads = journal_heads(&*client, &chain).await?;
    let held = receipts_held(&*client, profile, &chain).await?;
    if held.iter().all(|(_, all, fresh)| all == fresh) {
        let tx = client.transaction().await?;
        lock_ancestries(&tx, &chain).await?;
        let waiting = busy(&tx, &chain).await?;
        if !waiting.is_empty() || journal_heads(&tx, &chain).await? != scanned_heads {
            report.busy.extend(chain.iter().copied());
            return Ok(chain);
        }
        for (table, _, fresh) in held {
            report.table(&table).skipped += fresh;
        }
        tx.commit().await?;
        return Ok(chain);
    }

    // New events during this scan require deferral after locking, so the
    // redaction run revisits the whole chain.
    // The journal is read and scanned outside the transaction.
    let mut local = Report::default();
    let mut events = Vec::new();
    for row in client
        .query(
            "SELECT e.thread_id, e.seq, jsonb_build_object('thread_id', e.thread_id, 'seq', e.seq),
                    e.payload, sha256(convert_to(e.payload::text, 'UTF8')),
                    coalesce(r.sha256 = sha256(convert_to(e.payload::text, 'UTF8')), false)
               FROM thread_events e
               LEFT JOIN redaction_receipts r
                 ON r.table_name = 'thread_events' AND r.profile_id = $2
                AND r.key = jsonb_build_object('thread_id', e.thread_id, 'seq', e.seq)
              WHERE e.thread_id = ANY($1)
              ORDER BY e.thread_id, e.seq",
            &[&chain, &profile],
        )
        .await?
    {
        if row.get::<_, bool>(5) {
            local.table("thread_events").skipped += 1;
            continue;
        }
        local.table("thread_events").scanned += 1;
        let payload: Value = row.get(3);
        let (redacted, found) = scan::redact_json(matcher, &payload);
        let digest: Vec<u8> = row.get(4);
        events.push(Event {
            thread: row.get(0),
            seq: row.get(1),
            key: row.get(2),
            digest: digest.try_into().expect("sha256 is 32 bytes"),
            change: (redacted != payload).then_some((redacted, found)),
        });
    }

    let tx = client.transaction().await?;
    // The fence first: a pause, cancel or retire waits for this transaction
    // to end, and one that came first refuses it.
    if let Some(fence) = fence
        && tx
            .query_opt(
                &Fence::sql(1),
                &[&fence.run, &fence.generation, &fence.states],
            )
            .await?
            .is_none()
    {
        report.fenced = true;
        return Ok(chain);
    }
    lock_ancestries(&tx, &chain).await?;
    if journal_heads(&tx, &chain).await? != scanned_heads {
        report.busy.extend(chain.iter().copied());
        return Ok(chain);
    }
    let waiting = busy(&tx, &chain).await?;
    if !waiting.is_empty() {
        report.busy.extend(waiting);
        return Ok(chain);
    }
    let mut before = Vec::new();
    for id in &chain {
        before.push((
            implied_entries(&tx, *id).await?,
            stored_log(&tx, *id).await?,
            Redactions::load(&tx, *id).await?,
        ));
    }
    let mut aborted = journal(&tx, profile, run, &events, &mut local).await?;
    if aborted.is_none() {
        for (id, (implied, log, redactions)) in chain.iter().zip(&before) {
            let before = Before {
                implied,
                log,
                redactions,
            };
            aborted = memory(&tx, profile, matcher, run, *id, before, &mut local).await?;
            if aborted.is_some() {
                break;
            }
        }
    }
    match aborted {
        // Dropping the transaction rolls it back.
        Some(Abort::Stale) => report.stale += 1,
        Some(Abort::Busy(id)) => {
            report.busy.insert(id);
        }
        None => {
            tx.commit().await?;
            report.add(&local);
        }
    }
    Ok(chain)
}

/// Apply the journal's changes and record what was scanned.
async fn journal(
    tx: &impl GenericClient,
    profile: Uuid,
    run: Uuid,
    events: &[Event],
    local: &mut Report,
) -> Result<Option<Abort>> {
    for event in events {
        let Some((payload, found)) = &event.change else {
            stores::receipt(tx, "thread_events", &event.key, profile, &event.digest).await?;
            local.receipts += 1;
            continue;
        };
        let outcome = crate::redaction::redact_event(
            tx,
            event.thread,
            event.seq,
            &event.digest,
            payload,
            profile,
            run,
            found,
        )
        .await?;
        match outcome {
            crate::redaction::Outcome::Applied => {
                local.table("thread_events").redacted += 1;
                scan::add(&mut local.findings, found);
                let (_, digest) = crate::redaction::read_event(tx, event.thread, event.seq)
                    .await?
                    .ok_or_else(|| Error::Internal("a redacted event is gone".into()))?;
                stores::receipt(tx, "thread_events", &event.key, profile, &digest).await?;
            }
            crate::redaction::Outcome::Unchanged => {
                stores::receipt(tx, "thread_events", &event.key, profile, &event.digest).await?;
                local.receipts += 1;
            }
            crate::redaction::Outcome::Stale => return Ok(Some(Abort::Stale)),
            crate::redaction::Outcome::Busy => return Ok(Some(Abort::Busy(event.thread))),
        }
    }
    Ok(None)
}

/// A thread's memory as it was before its journal was redacted.
struct Before<'a> {
    implied: &'a [LogEntry],
    log: &'a [Stored],
    redactions: &'a Redactions,
}

/// Remake and redact one thread's memory messages, then its summaries.
async fn memory(
    tx: &impl GenericClient,
    profile: Uuid,
    matcher: &Matcher,
    run: Uuid,
    id: Uuid,
    before: Before<'_>,
    local: &mut Report,
) -> Result<Option<Abort>> {
    let implied = implied_entries(tx, id).await?;
    if implied.len() != before.implied.len() {
        return Err(Error::Internal(format!(
            "thread {id}: redacting its journal changed how many memory messages it implies"
        )));
    }
    let log_store = stores::store("thread_memory_log").expect("a store");
    let items = stores::of_thread(tx, log_store, profile, id).await?;
    if items.len() != before.log.len() {
        return Err(Error::Internal(format!(
            "thread {id}: its memory changed under its lock"
        )));
    }
    // Each message's text after the scan, by position.
    let mut texts = Vec::with_capacity(items.len());
    for (i, (row, item)) in before.log.iter().zip(&items).enumerate() {
        let made = before
            .implied
            .get(i)
            .is_some_and(|want| matches(row, want, before.redactions));
        let target = if made {
            before
                .redactions
                .apply(row.seq, implied[i].text.as_deref().unwrap_or_default())
        } else {
            local.memory_unmatched += 1;
            row.text.clone()
        };
        let (text, found) = matcher.redact(&target);
        if made {
            scan::add(&mut local.memory_only, &found);
        }
        let content = json!({"text": text});
        if let Some(abort) = write(
            tx,
            log_store.table,
            item,
            &content,
            &found,
            profile,
            run,
            local,
        )
        .await?
        {
            return Ok(Some(abort));
        }
        texts.push(text);
    }

    // Summaries, children before parents (the items come by level).
    let node_store = stores::store("thread_memory_nodes").expect("a store");
    let mut lines: HashMap<(u32, u64), (String, String)> = HashMap::new();
    for item in stores::of_thread(tx, node_store, profile, id).await? {
        let part = Part {
            level: item.key["level"].as_u64().unwrap_or_default() as u32,
            index: item.key["idx"].as_u64().unwrap_or_default(),
        };
        let line = item.content["text"].as_str().unwrap_or_default().to_owned();
        let digest = item.content["digest"].as_str().map(str::to_owned);
        // What it was made from, before and after.
        let sources: Option<([String; 2], [String; 2])> = if part.level == 0 {
            before.log.get(part.index as usize).map(|row| {
                (
                    [row.kind.clone(), row.text.clone()],
                    [row.kind.clone(), texts[part.index as usize].clone()],
                )
            })
        } else {
            let left = lines.get(&(part.level - 1, part.index * 2));
            let right = lines.get(&(part.level - 1, part.index * 2 + 1));
            left.zip(right)
                .map(|(l, r)| ([l.0.clone(), r.0.clone()], [l.1.clone(), r.1.clone()]))
        };
        let held = digest.as_deref().is_some_and(|digest| {
            sources.as_ref().is_some_and(|(old, _)| {
                memory::node_digest(part, [old[0].as_str(), old[1].as_str()], &line) == digest
            })
        });
        let (redacted, found) = matcher.redact(&line);
        let new_digest = match (&sources, held) {
            (Some((_, new)), true) => Some(memory::node_digest(
                part,
                [new[0].as_str(), new[1].as_str()],
                &redacted,
            )),
            _ => digest.clone(),
        };
        if new_digest != digest {
            local.summaries_redigested += 1;
        }
        let content = json!({"text": redacted, "digest": new_digest});
        if let Some(abort) = write(
            tx,
            node_store.table,
            &item,
            &content,
            &found,
            profile,
            run,
            local,
        )
        .await?
        {
            return Ok(Some(abort));
        }
        lines.insert((part.level, part.index), (line, redacted));
    }
    Ok(None)
}

/// Write one memory item's new content, or its receipt if it needs none.
#[allow(clippy::too_many_arguments)]
async fn write(
    tx: &impl GenericClient,
    table: &str,
    item: &stores::Item,
    content: &Value,
    found: &scan::Counts,
    profile: Uuid,
    run: Uuid,
    local: &mut Report,
) -> Result<Option<Abort>> {
    if *content == item.content {
        if item.fresh {
            local.table(table).skipped += 1;
        } else {
            local.table(table).scanned += 1;
            stores::receipt(tx, table, &item.key, profile, &item.digest).await?;
            local.receipts += 1;
        }
        return Ok(None);
    }
    local.table(table).scanned += 1;
    match stores::write(
        tx,
        table,
        &item.key,
        &item.digest,
        content,
        profile,
        run,
        // The transaction already holds the fence.
        None,
        found,
    )
    .await?
    {
        Written::Applied => {
            local.table(table).redacted += 1;
            scan::add(&mut local.findings, found);
            Ok(None)
        }
        Written::Unchanged => {
            stores::receipt(tx, table, &item.key, profile, &item.digest).await?;
            local.receipts += 1;
            Ok(None)
        }
        Written::Stale => Ok(Some(Abort::Stale)),
        Written::Busy => Ok(Some(Abort::Busy(
            item.key["thread_id"]
                .as_str()
                .and_then(|t| t.parse().ok())
                .unwrap_or_default(),
        ))),
        Written::Refused(why) => Err(Error::Internal(format!("{table}: {why}"))),
        Written::Fenced => Err(Error::Internal(format!(
            "{table}: a write without a fence was fenced"
        ))),
    }
}

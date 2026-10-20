//! OptChat on the journal: a thread's memory log is a function of its
//! journal, and every summary records what it was made from.
//!
//! [`rebuild_entries`] replays the journal's turns through [`turn_entries`],
//! the function the runtime appends with, so a stored log can be checked and
//! a damaged one restored from the journal: PostgreSQL's journal stays the
//! authority, the memory is derived. Summaries carry the digest of their
//! sources and line (migration 32, [`memory::node_digest`]), so a summary
//! that no longer matches what it summarizes is found too.

use super::run::turn_entries;
use super::*;

/// The memory log the journal implies. A turn is the latest person's message
/// after the previous end (as `open_run` finds it); its own events start
/// after its first `turn.started`, and its entries are appended when it ends,
/// unless the end says the turn left no memory.
pub(super) fn rebuild_entries(events: &[StoredEvent]) -> Vec<LogEntry> {
    struct Open<'a> {
        text: &'a str,
        at: i64,
        started: bool,
        events: Vec<StoredEvent>,
    }
    let mut entries = Vec::new();
    let mut open: Option<Open> = None;
    for event in events {
        let kind = event.kind.as_str();
        if kind == "user.message" {
            open = Some(Open {
                text: event.payload["text"].as_str().unwrap_or_default(),
                at: event.at_unix,
                started: false,
                events: Vec::new(),
            });
        } else if TERMINAL.contains(&kind) {
            if let Some(turn) = open.take()
                && event.payload["memory"] != json!(false)
            {
                entries.extend(turn_entries(turn.text, turn.at, &turn.events));
            }
        } else if let Some(turn) = &mut open {
            if kind == "turn.started" && !turn.started {
                turn.started = true;
                turn.events.clear();
            } else {
                turn.events.push(event.clone());
            }
        }
    }
    entries
}

/// What a check of one thread's memory found.
#[derive(Debug, Default, Serialize)]
pub struct MemoryCheck {
    pub thread: Uuid,
    /// Messages the journal implies, and messages the log holds.
    pub expected: usize,
    pub stored: usize,
    /// Positions whose kind or text differ from what the journal implies.
    pub differing: Vec<u64>,
    /// Positions that match but for their time: logs written before the
    /// runtime took times from the journal.
    pub retimed: Vec<u64>,
    /// Summaries (level, index) that do not match their recorded digest:
    /// their sources or their line changed.
    pub mismatched: Vec<(u32, u64)>,
    /// Summaries stored before provenance was recorded.
    pub unrecorded: usize,
    /// Why the thread was not checked (a thread that cannot run keeps no
    /// memory to compare).
    pub skipped: Option<String>,
}

impl MemoryCheck {
    pub fn ok(&self) -> bool {
        self.skipped.is_none()
            && self.expected == self.stored
            && self.differing.is_empty()
            && self.mismatched.is_empty()
    }
}

/// The memory log a thread's journal implies, starting with what it took
/// over from its predecessors: each predecessor's log as of the journal seq
/// it was copied through (its `thread.created` `predecessor`), then its own
/// turns.
pub(super) async fn implied_entries(
    client: &impl GenericClient,
    id: Uuid,
) -> Result<Vec<LogEntry>> {
    // Walk up to the first thread, then rebuild from there down.
    let mut chain = vec![(id, events_after(client, id, 0).await?)];
    loop {
        let events = &chain[chain.len() - 1].1;
        let Some(link) = events
            .first()
            .filter(|e| e.kind == "thread.created")
            .and_then(|e| e.payload.get("predecessor"))
        else {
            break;
        };
        let (Some(from), Some(through)) = (
            link["thread"].as_str().and_then(|t| t.parse::<Uuid>().ok()),
            link["through_seq"].as_i64(),
        ) else {
            return Err(Error::Internal(format!(
                "thread {id}: a malformed predecessor record"
            )));
        };
        if chain.iter().any(|(seen, _)| *seen == from) || chain.len() > 64 {
            return Err(Error::Internal(format!(
                "thread {id}: its predecessors loop"
            )));
        }
        let mut before = events_after(client, from, 0).await?;
        before.retain(|e| e.seq <= through);
        chain.push((from, before));
    }
    Ok(chain
        .iter()
        .rev()
        .flat_map(|(_, events)| rebuild_entries(events))
        .collect())
}

/// A log row as stored.
pub(super) struct Stored {
    pub seq: u64,
    pub kind: String,
    pub text: String,
    pub at: i64,
}

pub(super) async fn stored_log(client: &impl GenericClient, id: Uuid) -> Result<Vec<Stored>> {
    Ok(client
        .query(
            "SELECT seq, kind, text, at FROM thread_memory_log WHERE thread_id = $1 ORDER BY seq",
            &[&id],
        )
        .await?
        .iter()
        .map(|row| Stored {
            seq: row.get::<_, i64>(0) as u64,
            kind: row.get(1),
            text: row.get(2),
            at: row.get(3),
        })
        .collect())
}

pub(super) fn same(row: &Stored, want: &LogEntry) -> bool {
    row.kind == want.kind.tag() && row.text == want.text.as_deref().unwrap_or_default()
}

impl Threads {
    /// Compare a thread's stored memory with what its journal implies, and
    /// each summary with its recorded digest. It only reads, and is not
    /// served over HTTP: operators run `hearth-control thread memory check`.
    pub async fn check_memory(&self, id: Uuid) -> Result<MemoryCheck> {
        let thread = self.thread(id).await?;
        let mut check = MemoryCheck {
            thread: id,
            ..Default::default()
        };
        if let Some(reason) = thread.execution_block_reason() {
            check.skipped = Some(reason.to_string());
            return Ok(check);
        }
        let mut client = self.inner.pool.get().await?;
        // One snapshot for the journal, the log and the nodes.
        let tx = client
            .build_transaction()
            .isolation_level(tokio_postgres::IsolationLevel::RepeatableRead)
            .read_only(true)
            .start()
            .await?;
        let expected = implied_entries(&*tx, id).await?;
        let log = stored_log(&*tx, id).await?;
        check.expected = expected.len();
        check.stored = log.len();
        for (row, want) in log.iter().zip(&expected) {
            if !same(row, want) {
                check.differing.push(row.seq);
            } else if row.at != want.at {
                check.retimed.push(row.seq);
            }
        }
        let nodes: HashMap<(u32, u64), (String, Option<String>)> = tx
            .query(
                "SELECT level, idx, text, digest FROM thread_memory_nodes WHERE thread_id = $1",
                &[&id],
            )
            .await?
            .iter()
            .map(|row| {
                (
                    (row.get::<_, i32>(0) as u32, row.get::<_, i64>(1) as u64),
                    (row.get(2), row.get(3)),
                )
            })
            .collect();
        let mut keys: Vec<_> = nodes.keys().copied().collect();
        keys.sort();
        for (level, index) in keys {
            let (line, digest) = &nodes[&(level, index)];
            let Some(digest) = digest else {
                check.unrecorded += 1;
                continue;
            };
            let part = Part { level, index };
            let sources = if level == 0 {
                log.get(index as usize)
                    .map(|row| [row.kind.as_str(), row.text.as_str()])
            } else {
                nodes
                    .get(&(level - 1, index * 2))
                    .zip(nodes.get(&(level - 1, index * 2 + 1)))
                    .map(|(left, right)| [left.0.as_str(), right.0.as_str()])
            };
            if sources
                .map(|sources| memory::node_digest(part, sources, line))
                .as_ref()
                != Some(digest)
            {
                check.mismatched.push((level, index));
            }
        }
        tx.commit().await?;
        Ok(check)
    }

    /// Put back the messages a thread's memory log is missing, from its
    /// journal (`hearth-control thread memory restore`, the local admin
    /// only, audited). What the log holds must be a prefix of what the
    /// journal implies (an empty log is); anything else is refused.
    /// Summaries and the view are kept: the summaries' digests then say
    /// whether the restored messages are the ones they were made from.
    /// Returns how many messages were restored. It never writes the journal.
    pub async fn restore_memory<R: HostRpc>(
        &self,
        control: &Control<R>,
        who: &Principal,
        id: Uuid,
    ) -> Result<usize> {
        let thread = self
            .authorized(control, who, id, Action::RepairMemory)
            .await?;
        let restored = self.restore_memory_log(&thread).await?;
        control
            .record_ok(
                who,
                Action::RepairMemory,
                Some(thread.team_id),
                Some(thread.machine_id),
                json!({"thread": id, "restored": restored}),
            )
            .await?;
        Ok(restored)
    }

    async fn restore_memory_log(&self, thread: &Thread) -> Result<usize> {
        let id = thread.id;
        if let Some(reason) = thread.execution_block_reason() {
            return Err(Error::Conflict(format!(
                "thread {id} keeps no memory to restore: {reason}"
            )));
        }
        let mut client = self.inner.pool.get().await?;
        let tx = client.transaction().await?;
        // Under the thread lock no turn appends meanwhile.
        lock(&*tx, id).await?;
        let expected = implied_entries(&*tx, id).await?;
        let log = stored_log(&*tx, id).await?;
        if log.len() > expected.len()
            || log
                .iter()
                .zip(&expected)
                .any(|(row, want)| !same(row, want))
        {
            return Err(Error::Conflict(format!(
                "thread {id}'s memory log is not a prefix of what its journal implies; not restoring"
            )));
        }
        let missing = &expected[log.len()..];
        for (seq, entry) in (log.len()..).zip(missing) {
            tx.execute(
                "INSERT INTO thread_memory_log (thread_id, seq, kind, text, at) VALUES ($1, $2, $3, $4, $5)",
                &[
                    &id,
                    &(seq as i64),
                    &entry.kind.tag(),
                    &entry.text.as_deref().unwrap_or_default(),
                    &entry.at,
                ],
            )
            .await?;
        }
        tx.commit().await?;
        Ok(missing.len())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event(seq: i64, kind: &str, payload: Value) -> StoredEvent {
        StoredEvent {
            seq,
            at_unix: 1_000 + seq,
            actor_kind: "system".into(),
            actor_user: None,
            kind: kind.into(),
            payload,
            machine_seq: seq,
        }
    }

    fn texts(entries: &[LogEntry]) -> Vec<(&'static str, &str, i64)> {
        entries
            .iter()
            .map(|e| (e.kind.tag(), e.text.as_deref().unwrap_or_default(), e.at))
            .collect()
    }

    #[test]
    fn a_turn_is_its_message_at_its_own_time_then_what_followed_its_first_start() {
        let events = [
            event(1, "thread.created", json!({})),
            event(2, "user.message", json!({"text": "hello"})),
            event(
                3,
                "assistant.message",
                json!({"text": "before the start", "tool_calls": []}),
            ),
            event(4, "turn.started", json!({})),
            event(
                5,
                "assistant.message",
                json!({"text": "hi", "tool_calls": []}),
            ),
            event(6, "turn.resumed", json!({})),
            event(7, "turn.started", json!({})),
            event(
                8,
                "assistant.message",
                json!({"text": "again", "tool_calls": []}),
            ),
            event(9, "turn.completed", json!({})),
            event(
                10,
                "assistant.message",
                json!({"text": "after the end", "tool_calls": []}),
            ),
        ];
        assert_eq!(
            texts(&rebuild_entries(&events)),
            [
                ("user", "hello", 1_002),
                ("talk", "hi", 1_005),
                ("talk", "again", 1_008)
            ]
        );
    }

    #[test]
    fn an_unended_message_gives_way_to_the_next_and_an_open_turn_adds_nothing() {
        let events = [
            event(1, "user.message", json!({"text": "never ran"})),
            event(2, "user.message", json!({"text": "ran"})),
            event(3, "turn.failed", json!({"error": "x"})),
            event(4, "user.message", json!({"text": "still running"})),
            event(5, "turn.started", json!({})),
        ];
        assert_eq!(texts(&rebuild_entries(&events)), [("user", "ran", 1_002)]);
    }

    #[test]
    fn a_turn_that_says_it_left_no_memory_adds_none() {
        let events = [
            event(1, "user.message", json!({"text": "blocked"})),
            event(2, "turn.started", json!({})),
            event(3, "turn.stopped", json!({"reason": "x", "memory": false})),
            event(4, "user.message", json!({"text": "kept"})),
            event(5, "turn.cancelled", json!({})),
        ];
        assert_eq!(texts(&rebuild_entries(&events)), [("user", "kept", 1_004)]);
    }
}

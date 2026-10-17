//! The journal and small helpers shared by the thread modules.

use super::*;

pub(super) struct AbortOnDrop(pub(super) JoinHandle<()>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// Take the thread's row lock for the rest of the transaction: every
/// journal append happens under it, so seqs never collide.
pub(super) async fn lock(tx: &impl GenericClient, id: Uuid) -> Result<()> {
    tx.query_one("SELECT 1 FROM threads WHERE id = $1 FOR UPDATE", &[&id])
        .await?;
    Ok(())
}

/// Append one journal event. Call it holding the thread's row lock
/// ([`lock`]); the retry covers a writer that did not.
pub(super) async fn insert_event(
    client: &impl GenericClient,
    thread: Uuid,
    actor: &Principal,
    kind: &str,
    payload: Value,
) -> Result<StoredEvent> {
    let (actor_kind, actor_user) = match actor {
        Principal::User { id, .. } => ("user", Some(*id)),
        Principal::System | Principal::LocalAdmin => ("system", None),
    };
    let mut tries = 0;
    loop {
        let result = client
            .query_one(
                "INSERT INTO thread_events (thread_id, seq, actor_kind, actor_user, kind, payload)
                 VALUES ($1, (SELECT coalesce(max(seq), 0) + 1 FROM thread_events WHERE thread_id = $1),
                         $2, $3, $4, $5)
                 RETURNING seq, extract(epoch FROM at)::bigint, actor_kind, actor_user, kind, payload",
                &[&thread, &actor_kind, &actor_user, &kind, &payload],
            )
            .await;
        match result {
            Ok(row) => return Ok(event_from_row(&row)),
            // Two writers took the same next seq; the loser takes the one after.
            Err(err)
                if tries < 5
                    && err.code() == Some(&tokio_postgres::error::SqlState::UNIQUE_VIOLATION) =>
            {
                tries += 1;
            }
            Err(err) => return Err(err.into()),
        }
    }
}

pub(super) fn event_from_row(row: &tokio_postgres::Row) -> StoredEvent {
    StoredEvent {
        seq: row.get(0),
        at_unix: row.get(1),
        actor_kind: row.get(2),
        actor_user: row.get(3),
        kind: row.get(4),
        payload: row.get(5),
    }
}

pub(super) async fn wait_cancelled(
    cancelled: &mut watch::Receiver<Option<Principal>>,
) -> Option<Principal> {
    loop {
        if let Some(by) = cancelled.borrow_and_update().clone() {
            return Some(by);
        }
        if cancelled.changed().await.is_err() {
            // The sender is gone: nobody can cancel any more.
            std::future::pending::<()>().await;
        }
    }
}

pub(super) fn check_message(text: &str) -> Result<()> {
    if text.trim().is_empty() {
        return Err(Error::Invalid("a message needs text".into()));
    }
    if text.len() > 200_000 {
        return Err(Error::Invalid("a message has at most 200,000 bytes".into()));
    }
    Ok(())
}

pub(super) fn check_mode(mode: &str) -> Result<()> {
    match mode {
        "auto" | "ask" => Ok(()),
        _ => Err(Error::Invalid("mode is `auto` or `ask`".into())),
    }
}

pub(super) fn title_from(message: &str) -> String {
    let first = message
        .lines()
        .find(|l| !l.trim().is_empty())
        .unwrap_or("thread");
    let title: String = first.trim().chars().take(80).collect();
    if title.is_empty() {
        "thread".into()
    } else {
        title
    }
}

/// Digest of everything that shapes the agent: the system text, the view
/// doc, the compressor prompts and the tools on offer.
pub(super) fn profile_digest() -> String {
    let mut hash = Sha256::new();
    for part in [SYSTEM, prompts::VIEW_DOC, prompts::COMPACT, prompts::SCALE] {
        hash.update((part.len() as u64).to_be_bytes());
        hash.update(part.as_bytes());
    }
    for spec in tools::builtin() {
        let text = format!("{}|{}|{}", spec.name, spec.description, spec.parameters);
        hash.update((text.len() as u64).to_be_bytes());
        hash.update(text.as_bytes());
    }
    format!("sha256:{}", hex(&hash.finalize()))
}

pub(super) fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Seconds, for `make_interval(secs => …)`.
pub(super) fn lease_interval(lease: Duration) -> f64 {
    lease.as_secs_f64()
}

pub(super) fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

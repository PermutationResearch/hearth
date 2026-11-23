//! The journal and small helpers shared by the thread modules.

use super::*;

pub(super) struct AbortOnDrop(pub(super) JoinHandle<()>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// Lock complete ancestor chains before any target row, root first. Token
/// accounting and parent tools share these rows, so child-first locks invert
/// with a parent steering its child. A thread's one link up is its parent or
/// its predecessor (migration 33), whose budget it shares.
pub(super) async fn lock_ancestries(tx: &impl GenericClient, ids: &[Uuid]) -> Result<()> {
    let rows = tx
        .query(
            "WITH RECURSIVE lineage AS (
             SELECT id, coalesce(parent_thread_id, predecessor_thread_id) AS up, ARRAY[id] AS path
               FROM threads WHERE id = ANY($1)
             UNION ALL
             SELECT t.id, coalesce(t.parent_thread_id, t.predecessor_thread_id), l.path || t.id
               FROM threads t JOIN lineage l ON t.id = l.up
              WHERE NOT t.id = ANY(l.path)
         ), ordered AS (SELECT id, max(cardinality(path)) AS distance FROM lineage GROUP BY id)
         SELECT t.id FROM threads t JOIN ordered o ON o.id = t.id
          ORDER BY o.distance DESC, t.id FOR UPDATE OF t",
            &[&ids],
        )
        .await?;
    if rows.is_empty() {
        return Err(Error::NotFound("the thread no longer exists".into()));
    }
    Ok(())
}

pub(super) async fn lock_ancestry(tx: &impl GenericClient, id: Uuid) -> Result<()> {
    lock_ancestries(tx, &[id]).await
}

/// Local tools may mutate a descendant or parent. Lock both chains together
/// before validating the caller, rather than holding a leaf while awaiting it.
pub(crate) async fn lock(tx: &impl GenericClient, id: Uuid) -> Result<()> {
    let caller = RUN_OWNER.try_with(Clone::clone).ok();
    let mut ids = vec![id];
    if let Some((caller, _)) = &caller {
        ids.push(*caller);
    }
    lock_ancestries(tx, &ids).await?;
    if let Some((caller, owner)) = caller {
        telemetry::require_lease(tx, caller, &owner).await?;
    }
    Ok(())
}

pub(super) async fn lock_current_run(tx: &impl GenericClient) -> Result<()> {
    if let Ok((id, owner)) = RUN_OWNER.try_with(Clone::clone) {
        lock_ancestry(tx, id).await?;
        telemetry::require_lease(tx, id, &owner).await?;
    }
    Ok(())
}

/// Who wrote a journal event. This is not who is allowed to do something: a
/// [`Principal`] answers that, and an agent's authority stays its person's
/// ([`Thread::starter`]). An `Author` cannot be passed where a person decides.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Author {
    Person(Uuid),
    /// A thread's agent, writing for the person it runs under
    /// (docs/plans/child-agent-governance.md, slice 1).
    Agent {
        person: Uuid,
        thread: Uuid,
    },
    System,
}

impl From<&Principal> for Author {
    fn from(actor: &Principal) -> Self {
        match actor {
            Principal::User { id, .. } => Author::Person(*id),
            Principal::System | Principal::LocalAdmin => Author::System,
        }
    }
}

/// Append one journal event. Call it holding the thread's row lock
/// ([`lock`]), inside a transaction: the event takes the thread's next seq and
/// its machine's next number, whose counter row stays locked until commit
/// (migration 0008). One transaction appends to one thread only, or to a
/// thread and the successor it starts on the same machine (one counter), so
/// two transactions never wait on each other's counters in opposite orders.
pub(crate) async fn insert_event(
    client: &impl GenericClient,
    thread: Uuid,
    actor: &Principal,
    kind: &str,
    payload: Value,
) -> Result<StoredEvent> {
    insert_event_by(client, thread, actor.into(), kind, payload).await
}

/// The same, naming the event's author. An agent's event also carries the
/// acting thread as `by_thread`, in the payload the integrity chain covers.
pub(super) async fn insert_event_by(
    client: &impl GenericClient,
    thread: Uuid,
    author: Author,
    kind: &str,
    mut payload: Value,
) -> Result<StoredEvent> {
    keep_out_nul(&mut payload);
    let (actor_kind, actor_user) = match author {
        Author::Person(person) => ("user", Some(person)),
        Author::Agent { person, thread: by } => {
            let Value::Object(fields) = &mut payload else {
                return Err(Error::Internal(format!(
                    "an agent's {kind} event has no object payload"
                )));
            };
            fields.insert("by_thread".into(), json!(by));
            ("agent", Some(person))
        }
        Author::System => ("system", None),
    };
    let counter = client
        .query_one(
            "INSERT INTO machine_event_counters (machine_id, seq)
             SELECT machine_id, 1 FROM threads WHERE id = $1
             ON CONFLICT (machine_id) DO UPDATE SET seq = machine_event_counters.seq + 1
             RETURNING machine_id, seq",
            &[&thread],
        )
        .await?;
    let machine: Uuid = counter.get(0);
    let machine_seq: i64 = counter.get(1);
    let row = client
        .query_one(
            &format!(
                "INSERT INTO thread_events
                    (thread_id, seq, machine_id, machine_seq, actor_kind, actor_user, kind, payload)
                 VALUES ($1, (SELECT coalesce(max(seq), 0) + 1 FROM thread_events WHERE thread_id = $1),
                         $2, $3, $4, $5, $6, $7)
                 RETURNING {EVENT_COLUMNS}"
            ),
            &[&thread, &machine, &machine_seq, &actor_kind, &actor_user, &kind, &payload],
        )
        .await?;
    Ok(event_from_row(&row))
}

/// PostgreSQL's jsonb and text cannot hold U+0000, so one NUL in a command's
/// output or a model's text would fail the append and end the turn. Each
/// becomes U+FFFD, as an invalid byte in a command's output already does.
/// The memory and the model's next request are built from the journal, so
/// they see the same text.
fn keep_out_nul(value: &mut Value) {
    match value {
        Value::String(text) if text.contains('\0') => *text = text.replace('\0', "\u{FFFD}"),
        Value::Array(items) => items.iter_mut().for_each(keep_out_nul),
        Value::Object(fields) if fields.keys().any(|key| key.contains('\0')) => {
            *fields = std::mem::take(fields)
                .into_iter()
                .map(|(key, mut field)| {
                    keep_out_nul(&mut field);
                    (key.replace('\0', "\u{FFFD}"), field)
                })
                .collect();
        }
        Value::Object(fields) => fields.values_mut().for_each(keep_out_nul),
        _ => {}
    }
}

/// Count tokens against the thread and every thread it is a subagent of
/// (T-D7: a subagent spends from its parent's budget) or a successor of (a
/// successor spends from its predecessor's). Call with the ancestor chain
/// already locked root first, before any journal append acquires the
/// machine's event counter.
pub(super) async fn add_usage(client: &impl GenericClient, id: Uuid, tokens: i64) -> Result<()> {
    client
        .execute(
            "WITH RECURSIVE chain AS (
                 SELECT id, coalesce(parent_thread_id, predecessor_thread_id) AS up FROM threads WHERE id = $1
                 UNION ALL
                 SELECT t.id, coalesce(t.parent_thread_id, t.predecessor_thread_id)
                   FROM threads t JOIN chain c ON t.id = c.up)
             UPDATE threads SET tokens_used = tokens_used + $2 WHERE id IN (SELECT id FROM chain)",
            &[&id, &tokens],
        )
        .await?;
    Ok(())
}

/// The columns [`event_from_row`] reads, in order.
pub(super) const EVENT_COLUMNS: &str =
    "seq, extract(epoch FROM at)::bigint, actor_kind, actor_user, kind, payload, machine_seq";

/// The thread's events after `after`, in order, as `client` sees them (in a
/// transaction: including what it inserted).
pub(super) async fn events_after(
    client: &impl GenericClient,
    thread: Uuid,
    after: i64,
) -> Result<Vec<StoredEvent>> {
    Ok(client
        .query(
            &format!(
                "SELECT {EVENT_COLUMNS} FROM thread_events WHERE thread_id = $1 AND seq > $2 ORDER BY seq"
            ),
            &[&thread, &after],
        )
        .await?
        .iter()
        .map(event_from_row)
        .collect())
}

pub(super) fn event_from_row(row: &tokio_postgres::Row) -> StoredEvent {
    StoredEvent {
        seq: row.get(0),
        at_unix: row.get(1),
        actor_kind: row.get(2),
        actor_user: row.get(3),
        kind: row.get(4),
        payload: row.get(5),
        machine_seq: row.get(6),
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

/// A client's turn id: short, printable.
pub(super) fn check_turn_id(turn: Option<String>) -> Result<Option<String>> {
    match turn {
        Some(t) if t.is_empty() || t.len() > 200 || t.chars().any(char::is_control) => Err(
            Error::Invalid("a turn id has 1 to 200 printable characters".into()),
        ),
        other => Ok(other),
    }
}

/// An absolute path, or `~` / `~/path` for the acting person's home (stored
/// by routines and teammates, resolved when a thread starts).
pub(super) fn check_workdir(workdir: &str) -> Result<()> {
    let home_relative = workdir == "~" || workdir.starts_with("~/");
    if !(workdir.starts_with('/') || home_relative)
        || workdir.len() > 1024
        || workdir.contains('\0')
    {
        return Err(Error::Invalid(
            "workdir is an absolute path, or ~ for the person's home".into(),
        ));
    }
    Ok(())
}

pub(super) fn check_verify(verify: Option<&str>) -> Result<()> {
    if let Some(verify) = verify
        && (verify.trim().is_empty() || verify.len() > 4096)
    {
        return Err(Error::Invalid(
            "verify is a command of 1 to 4096 bytes".into(),
        ));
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
/// doc, the compressor prompts, the tools on offer, a teammate's preamble
/// and the curated notes, when there are any.
pub(super) fn profile_digest(preamble: Option<&str>, notes: Option<&str>) -> String {
    let mut hash = Sha256::new();
    for part in [SYSTEM, prompts::VIEW_DOC, prompts::COMPACT, prompts::SCALE] {
        hash.update((part.len() as u64).to_be_bytes());
        hash.update(part.as_bytes());
    }
    if let Some(preamble) = preamble {
        hash.update(b"preamble");
        hash.update((preamble.len() as u64).to_be_bytes());
        hash.update(preamble.as_bytes());
    }
    if let Some(notes) = notes {
        hash.update(b"notes");
        hash.update((notes.len() as u64).to_be_bytes());
        hash.update(notes.as_bytes());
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

/// A cancellation belongs to the current run input and survives process loss.
/// Only a person's request ends a turn in that person's name: when an agent
/// asked, Hearth ends the turn, and the request itself names the agent.
pub(super) async fn requested_cancel(
    client: &impl GenericClient,
    id: Uuid,
) -> Result<Option<Principal>> {
    Ok(client.query_opt(
        "SELECT actor_kind, actor_user FROM thread_events WHERE thread_id = $1 AND kind = 'turn.cancel_requested' AND seq > coalesce((SELECT max(seq) FROM thread_events WHERE thread_id = $1 AND kind = ANY($2)), 0) ORDER BY seq DESC LIMIT 1",
        &[&id, &RUN_INPUTS.as_slice()],
    ).await?.map(|row| match (row.get::<_, &str>(0), row.get::<_, Option<Uuid>>(1)) {
        ("user", Some(id)) => Principal::User { id, instance_admin: false, via: crate::principal::Via::Internal },
        _ => Principal::System,
    }))
}

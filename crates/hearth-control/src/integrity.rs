//! Tamper evidence: recompute the audit log's and the thread journal's hash
//! chains (migration 27) from the stored columns, independently of the
//! database triggers that wrote them.
//!
//! A row edited in place breaks its own hash; a row edited with its hash
//! recomputed breaks the next row's `prev_hash`; a whole chain rewritten from
//! the edit onward is caught by an anchor kept outside the database (the audit
//! head recorded in each backup manifest) or, for a thread, by a later
//! `integrity.checkpoint` audit row that fixed its hash. Rows are read in
//! batches, so verification runs in bounded memory on any size of history.

use std::collections::BTreeMap;

use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio_postgres::GenericClient;
use uuid::Uuid;

use crate::audit::{self, Event, Outcome};
use crate::principal::Principal;
use crate::{Error, Result};

const BATCH: i64 = 5_000;
const SEPARATOR: u8 = 0x1f;
const GENESIS: [u8; 32] = [0; 32];

/// The action of a journal checkpoint row in the audit log.
pub const CHECKPOINT_ACTION: &str = "integrity.checkpoint";

/// What a verification found. `problems` is empty when both chains hold.
#[derive(Debug, Default)]
pub struct Report {
    pub audit_rows: i64,
    /// `(chain_seq, hash)` of the last audit row.
    pub audit_head: Option<(i64, [u8; 32])>,
    pub threads: i64,
    pub thread_events: i64,
    pub checkpoints: i64,
    pub problems: Vec<String>,
}

impl Report {
    pub fn ok(&self) -> bool {
        self.problems.is_empty()
    }
}

/// A point of the audit chain recorded outside the database.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Anchor {
    pub seq: i64,
    pub hash: [u8; 32],
}

impl std::str::FromStr for Anchor {
    type Err = Error;
    /// `SEQ:HEX`, as `hearth-control audit head` prints it.
    fn from_str(s: &str) -> Result<Anchor> {
        let bad = || Error::Invalid(format!("anchor {s:?} is not SEQ:64-hex-digits"));
        let (seq, hex) = s.split_once(':').ok_or_else(bad)?;
        Ok(Anchor {
            seq: seq.parse().map_err(|_| bad())?,
            hash: parse_hash(hex).ok_or_else(bad)?,
        })
    }
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn parse_hash(hex: &str) -> Option<[u8; 32]> {
    if hex.len() != 64 {
        return None;
    }
    let mut out = [0u8; 32];
    for (i, byte) in out.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16).ok()?;
    }
    Some(out)
}

fn chain(previous: &[u8; 32], fields: &[&str]) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(previous);
    for (i, field) in fields.iter().enumerate() {
        if i > 0 {
            hasher.update([SEPARATOR]);
        }
        hasher.update(field.as_bytes());
    }
    hasher.finalize().into()
}

fn stored(row: &tokio_postgres::Row, index: usize) -> Option<[u8; 32]> {
    row.get::<_, Option<Vec<u8>>>(index)
        .and_then(|v| <[u8; 32]>::try_from(v.as_slice()).ok())
}

/// Recompute both chains; check the journal checkpoints recorded in the audit
/// log and, when given, an anchor kept outside the database.
pub async fn verify(client: &impl GenericClient, anchor: Option<Anchor>) -> Result<Report> {
    let mut report = Report::default();
    let checkpoints = verify_audit(client, anchor, &mut report).await?;
    verify_threads(client, &checkpoints, &mut report).await?;
    Ok(report)
}

/// Thread heads fixed by checkpoints: `(thread, seq) -> (checkpoint seq, hash)`.
type Fixed = BTreeMap<(Uuid, i64), (i64, [u8; 32])>;

async fn verify_audit(
    client: &impl GenericClient,
    anchor: Option<Anchor>,
    report: &mut Report,
) -> Result<Fixed> {
    let mut previous = GENESIS;
    let mut expected_seq = 1i64;
    let mut fixed = Fixed::new();
    let mut anchor_seen = false;
    loop {
        let rows = client
            .query(
                "SELECT chain_seq,
                        ((extract(epoch FROM at) * 1000000)::bigint)::text,
                        actor_kind, coalesce(actor_user_id::text, ''), action,
                        coalesce(team_id::text, ''), coalesce(machine_id::text, ''),
                        coalesce(host_id::text, ''), outcome, detail::text,
                        prev_hash, hash
                   FROM audit_events WHERE chain_seq >= $1 ORDER BY chain_seq LIMIT $2",
                &[&expected_seq, &BATCH],
            )
            .await?;
        if rows.is_empty() {
            break;
        }
        for row in &rows {
            let seq: i64 = row.get(0);
            if seq != expected_seq {
                report.problems.push(format!(
                    "audit: row {expected_seq} is missing (next is {seq})"
                ));
            }
            let seq_text = seq.to_string();
            let fields: Vec<&str> = std::iter::once(seq_text.as_str())
                .chain((1..10).map(|i| row.get::<_, &str>(i)))
                .collect();
            let hash = chain(&previous, &fields);
            if stored(row, 10) != Some(previous) {
                report
                    .problems
                    .push(format!("audit: row {seq} does not follow row {}", seq - 1));
            }
            if stored(row, 11) != Some(hash) {
                report
                    .problems
                    .push(format!("audit: row {seq} was changed after it was written"));
            }
            if let Some(a) = anchor
                && a.seq == seq
            {
                anchor_seen = true;
                if a.hash != hash {
                    report.problems.push(format!(
                        "audit: row {seq} differs from the anchor kept outside the database"
                    ));
                }
            }
            if row.get::<_, &str>(4) == CHECKPOINT_ACTION {
                report.checkpoints += 1;
                let detail: Value = serde_json::from_str(row.get(9)).unwrap_or(Value::Null);
                for head in detail["threads"].as_array().into_iter().flatten() {
                    let thread = head["thread"].as_str().and_then(|t| t.parse().ok());
                    let at = head["seq"].as_i64();
                    let want = head["hash"].as_str().and_then(parse_hash);
                    match (thread, at, want) {
                        (Some(thread), Some(at), Some(want)) => {
                            fixed.insert((thread, at), (seq, want));
                        }
                        _ => report.problems.push(format!(
                            "audit: checkpoint {seq} has a malformed thread head"
                        )),
                    }
                }
            }
            previous = hash;
            report.audit_rows += 1;
            report.audit_head = Some((seq, hash));
            expected_seq = seq + 1;
        }
    }
    if let Some(a) = anchor
        && !anchor_seen
    {
        report.problems.push(format!(
            "audit: the anchored row {} is gone (the log has {} rows)",
            a.seq, report.audit_rows
        ));
    }
    let head = client
        .query_opt("SELECT seq, hash FROM audit_chain_head", &[])
        .await?;
    let recorded = head.map(|r| (r.get::<_, i64>(0), stored(&r, 1)));
    let computed = report
        .audit_head
        .map(|(s, h)| (s, Some(h)))
        .unwrap_or((0, Some(GENESIS)));
    if recorded != Some(computed) {
        report
            .problems
            .push("audit: the recorded chain head does not match the rows".into());
    }
    Ok(fixed)
}

async fn verify_threads(
    client: &impl GenericClient,
    fixed: &Fixed,
    report: &mut Report,
) -> Result<()> {
    let mut cursor = (Uuid::nil(), 0i64);
    let mut thread: Option<Uuid> = None;
    let mut previous = GENESIS;
    let mut expected_seq = 1i64;
    loop {
        let rows = client
            .query(
                "SELECT e.thread_id, e.seq, e.thread_id::text, e.seq::text,
                        ((extract(epoch FROM e.at) * 1000000)::bigint)::text,
                        e.actor_kind, coalesce(e.actor_user::text, ''), e.kind, e.payload::text,
                        e.prev_hash, e.hash
                   FROM thread_events e WHERE (e.thread_id, e.seq) > ($1, $2)
                  ORDER BY e.thread_id, e.seq LIMIT $3",
                &[&cursor.0, &cursor.1, &BATCH],
            )
            .await?;
        if rows.is_empty() {
            break;
        }
        for row in &rows {
            let id: Uuid = row.get(0);
            let seq: i64 = row.get(1);
            if thread != Some(id) {
                thread = Some(id);
                previous = GENESIS;
                expected_seq = 1;
                report.threads += 1;
            }
            if seq != expected_seq {
                report
                    .problems
                    .push(format!("thread {id}: event {expected_seq} is missing"));
            }
            let fields: Vec<&str> = (2..9).map(|i| row.get::<_, &str>(i)).collect();
            let hash = chain(&previous, &fields);
            if stored(row, 9) != Some(previous) {
                report.problems.push(format!(
                    "thread {id}: event {seq} does not follow event {}",
                    seq - 1
                ));
            }
            if stored(row, 10) != Some(hash) {
                report.problems.push(format!(
                    "thread {id}: event {seq} was changed after it was written"
                ));
            }
            if let Some((checkpoint, want)) = fixed.get(&(id, seq))
                && *want != hash
            {
                report.problems.push(format!(
                    "thread {id}: event {seq} differs from audit checkpoint {checkpoint}"
                ));
            }
            previous = hash;
            expected_seq = seq + 1;
            report.thread_events += 1;
            cursor = (id, seq);
        }
    }
    Ok(())
}

/// Record every thread's current head in the audit log, so the audit chain,
/// anchored outside the database, also fixes the journal at this point.
/// Returns the audit head after the checkpoint row.
pub async fn checkpoint(client: &impl GenericClient) -> Result<Anchor> {
    let heads = client
        .query(
            "SELECT DISTINCT ON (e.thread_id) e.thread_id::text, e.seq, e.hash
               FROM thread_events e ORDER BY e.thread_id, e.seq DESC",
            &[],
        )
        .await?;
    let threads: Vec<Value> = heads
        .iter()
        .map(|r| {
            json!({
                "thread": r.get::<_, &str>(0),
                "seq": r.get::<_, i64>(1),
                "hash": hex(&r.get::<_, Vec<u8>>(2)),
            })
        })
        .collect();
    audit::record(
        client,
        Event {
            actor: &Principal::System,
            action: CHECKPOINT_ACTION,
            outcome: Outcome::Ok,
            team: None,
            machine: None,
            host: None,
            detail: json!({"threads": threads}),
        },
    )
    .await?;
    head(client).await
}

/// The audit chain's head, as an [`Anchor`] to keep outside the database.
pub async fn head(client: &impl GenericClient) -> Result<Anchor> {
    let row = client
        .query_one("SELECT seq, hash FROM audit_chain_head", &[])
        .await?;
    Ok(Anchor {
        seq: row.get(0),
        hash: stored(&row, 1)
            .ok_or_else(|| Error::Internal("audit chain head is malformed".into()))?,
    })
}

impl std::fmt::Display for Anchor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}:{}", self.seq, hex(&self.hash))
    }
}

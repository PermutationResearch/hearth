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
//!
//! Since migration 34 a journal link covers each payload's digest, not the
//! payload, so a recorded redaction can replace a payload (historical
//! redaction). A stored payload must hash to its latest redaction's digest,
//! or to its original digest when it has none; each redaction record must
//! follow the one before and have its `redaction.applied` audit row.
//! Checkpoints written before that migration's one-time re-chain are checked
//! against the old hashes it kept (`v1_hash`), whose heads its
//! `integrity.rechain` audit row fixes.

use std::collections::BTreeMap;

use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::audit::{self, Event, Outcome};
use crate::db::GenericClient;
use crate::principal::Principal;
use crate::{Error, Result};

const BATCH: i64 = 5_000;
const SEPARATOR: u8 = 0x1f;
const GENESIS: [u8; 32] = [0; 32];

/// The action of a journal checkpoint row in the audit log.
pub const CHECKPOINT_ACTION: &str = "integrity.checkpoint";
/// The audit row of migration 34's one-time re-chain.
pub const RECHAIN_ACTION: &str = "integrity.rechain";
/// The audit row of one journal redaction.
pub const REDACTION_ACTION: &str = "redaction.applied";

/// What a verification found. `problems` is empty when both chains hold.
#[derive(Debug, Default)]
pub struct Report {
    pub audit_rows: i64,
    /// `(chain_seq, hash)` of the last audit row.
    pub audit_head: Option<(i64, [u8; 32])>,
    pub threads: i64,
    pub thread_events: i64,
    pub checkpoints: i64,
    /// Redaction records checked.
    pub redactions: i64,
    /// Boards and their posts (migration 67).
    pub boards: i64,
    pub board_posts: i64,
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
    let audit = verify_audit(client, anchor, &mut report).await?;
    verify_threads(client, &audit, &mut report).await?;
    verify_redactions(client, audit.redactions, &mut report).await?;
    verify_boards(client, &mut report).await?;
    verify_board_redactions(client, &mut report).await?;
    Ok(report)
}

/// Thread heads fixed by checkpoints: `(thread, seq) -> [(checkpoint seq,
/// hash)]`. One event can be fixed twice: before migration 34's re-chain
/// (old hash) and after it (new hash).
type Fixed = BTreeMap<(Uuid, i64), Vec<(i64, [u8; 32])>>;

/// What the audit chain fixes about the journal.
#[derive(Default)]
struct Audited {
    fixed: Fixed,
    /// The re-chain row's `chain_seq` and the digest of the old heads it
    /// recorded.
    rechain: Option<(i64, String)>,
    /// `redaction.applied` rows.
    redactions: i64,
}

async fn verify_audit(
    client: &impl GenericClient,
    anchor: Option<Anchor>,
    report: &mut Report,
) -> Result<Audited> {
    let mut previous = GENESIS;
    let mut expected_seq = 1i64;
    let mut audited = Audited::default();
    let fixed = &mut audited.fixed;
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
            if row.get::<_, &str>(4) == REDACTION_ACTION {
                audited.redactions += 1;
            }
            if row.get::<_, &str>(4) == RECHAIN_ACTION && audited.rechain.is_none() {
                let detail: Value = serde_json::from_str(row.get(9)).unwrap_or(Value::Null);
                let heads = detail["v1_heads_sha256"].as_str().unwrap_or_default();
                audited.rechain = Some((seq, heads.to_owned()));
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
                            fixed.entry((thread, at)).or_default().push((seq, want));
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
    Ok(audited)
}

async fn verify_threads(
    client: &impl GenericClient,
    audited: &Audited,
    report: &mut Report,
) -> Result<()> {
    let mut cursor = (Uuid::nil(), 0i64);
    let mut thread: Option<Uuid> = None;
    let mut previous = GENESIS;
    let mut expected_seq = 1i64;
    // Each thread's last old (pre-re-chain) hash, one line per thread in
    // thread order, digested as the re-chain row recorded them.
    let mut old_heads = Sha256::new();
    let mut old_head: Option<String> = None;
    let mut old_lines = 0usize;
    let mut take_old_head = |line: Option<String>| {
        if let Some(line) = line {
            if old_lines > 0 {
                old_heads.update(b"\n");
            }
            old_heads.update(line.as_bytes());
            old_lines += 1;
        }
    };
    loop {
        let rows = client
            .query(
                "SELECT e.thread_id, e.seq, e.thread_id::text, e.seq::text,
                        ((extract(epoch FROM e.at) * 1000000)::bigint)::text,
                        e.actor_kind, coalesce(e.actor_user::text, ''), e.kind,
                        encode(e.payload_sha256, 'hex'),
                        e.prev_hash, e.hash, e.payload::text, e.payload_sha256, e.v1_hash,
                        (SELECT r.to_sha256 FROM thread_event_redactions r
                          WHERE r.thread_id = e.thread_id AND r.seq = e.seq
                          ORDER BY r.ordinal DESC LIMIT 1)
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
                take_old_head(old_head.take());
                thread = Some(id);
                previous = GENESIS;
                expected_seq = 1;
                report.threads += 1;
            }
            let v1_hash = stored(row, 13);
            if let Some(old) = v1_hash {
                old_head = Some(format!("{id}:{seq}:{}", hex(&old)));
            }
            // The payload as stored: its latest redaction's digest, or the
            // digest it was written with.
            let payload: [u8; 32] = Sha256::digest(row.get::<_, &str>(11).as_bytes()).into();
            if Some(payload) != stored(row, 14).or(stored(row, 12)) {
                report.problems.push(format!(
                    "thread {id}: event {seq} was changed after it was written"
                ));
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
            for (checkpoint, want) in audited.fixed.get(&(id, seq)).into_iter().flatten() {
                // A checkpoint from before the re-chain fixed the old hash.
                let held = match audited.rechain {
                    Some((rechain, _)) if *checkpoint < rechain => v1_hash,
                    _ => Some(hash),
                };
                if held != Some(*want) {
                    report.problems.push(format!(
                        "thread {id}: event {seq} differs from audit checkpoint {checkpoint}"
                    ));
                }
            }
            previous = hash;
            expected_seq = seq + 1;
            report.thread_events += 1;
            cursor = (id, seq);
        }
    }
    take_old_head(old_head.take());
    if let Some((rechain, recorded)) = &audited.rechain {
        let computed = hex(&old_heads.finalize());
        if *recorded != computed {
            report.problems.push(format!(
                "journal: the hashes kept from before the re-chain differ from audit row {rechain}"
            ));
        }
    }
    Ok(())
}

/// Each redaction record follows the one before it (the first starts from
/// the payload's original digest) and has its `redaction.applied` audit row,
/// and there are as many records as such rows.
async fn verify_redactions(
    client: &impl GenericClient,
    audited: i64,
    report: &mut Report,
) -> Result<()> {
    let mut cursor = (Uuid::nil(), 0i64, 0i32);
    let mut event: Option<(Uuid, i64)> = None;
    let mut expected = (1i32, None::<[u8; 32]>);
    loop {
        let rows = client
            .query(
                "SELECT r.thread_id, r.seq, r.ordinal, r.from_sha256, r.to_sha256, e.payload_sha256,
                        EXISTS (SELECT 1 FROM audit_events a
                                 WHERE a.action = 'redaction.applied'
                                   AND a.detail->>'thread' = r.thread_id::text
                                   AND a.detail->>'seq' = r.seq::text
                                   AND a.detail->>'ordinal' = r.ordinal::text
                                   AND a.detail->>'from' = encode(r.from_sha256, 'hex')
                                   AND a.detail->>'to' = encode(r.to_sha256, 'hex'))
                   FROM thread_event_redactions r
                   JOIN thread_events e ON e.thread_id = r.thread_id AND e.seq = r.seq
                  WHERE (r.thread_id, r.seq, r.ordinal) > ($1, $2, $3)
                  ORDER BY r.thread_id, r.seq, r.ordinal LIMIT $4",
                &[&cursor.0, &cursor.1, &cursor.2, &BATCH],
            )
            .await?;
        if rows.is_empty() {
            break;
        }
        for row in &rows {
            let (id, seq, ordinal): (Uuid, i64, i32) = (row.get(0), row.get(1), row.get(2));
            if event != Some((id, seq)) {
                event = Some((id, seq));
                expected = (1, stored(row, 5));
            }
            if ordinal != expected.0 || stored(row, 3) != expected.1 {
                report.problems.push(format!(
                    "thread {id}: event {seq} redaction {ordinal} does not follow the one before"
                ));
            }
            if !row.get::<_, bool>(6) {
                report.problems.push(format!(
                    "thread {id}: event {seq} redaction {ordinal} has no audit record"
                ));
            }
            expected = (ordinal + 1, stored(row, 4));
            report.redactions += 1;
            cursor = (id, seq, ordinal);
        }
    }
    if report.redactions != audited {
        report.problems.push(format!(
            "journal: {audited} redactions are audited but {} are recorded",
            report.redactions
        ));
    }
    Ok(())
}

/// Each board's posts form one chain, in `seq` order, whose last link is the
/// head its row records (migration 67). A post's text must hash to its
/// latest recorded redaction's digest, or to the digest it was written with.
async fn verify_boards(client: &impl GenericClient, report: &mut Report) -> Result<()> {
    let mut cursor = (Uuid::nil(), 0i64);
    let mut board: Option<Uuid> = None;
    let mut previous = GENESIS;
    let mut expected_seq = 1i64;
    let mut heads: BTreeMap<Uuid, (i64, [u8; 32])> = BTreeMap::new();
    loop {
        let rows = client
            .query(
                "SELECT p.board_id, p.seq, p.board_id::text, p.seq::text,
                        ((extract(epoch FROM p.at) * 1000000)::bigint)::text,
                        p.author_kind, coalesce(p.author_user::text, ''),
                        coalesce(p.author_thread::text, ''), p.kind,
                        encode(p.text_sha256, 'hex'), coalesce(p.checks::text, ''),
                        p.prev_hash, p.hash, p.text, p.text_sha256,
                        (SELECT r.to_sha256 FROM board_post_redactions r
                          WHERE r.board_id = p.board_id AND r.seq = p.seq
                          ORDER BY r.ordinal DESC LIMIT 1)
                   FROM board_posts p WHERE (p.board_id, p.seq) > ($1, $2)
                  ORDER BY p.board_id, p.seq LIMIT $3",
                &[&cursor.0, &cursor.1, &BATCH],
            )
            .await?;
        if rows.is_empty() {
            break;
        }
        for row in &rows {
            let id: Uuid = row.get(0);
            let seq: i64 = row.get(1);
            if board != Some(id) {
                board = Some(id);
                previous = GENESIS;
                expected_seq = 1;
            }
            let text: [u8; 32] = Sha256::digest(row.get::<_, &str>(13).as_bytes()).into();
            if Some(text) != stored(row, 15).or(stored(row, 14)) {
                report.problems.push(format!(
                    "board {id}: post {seq} was changed after it was written"
                ));
            }
            if seq != expected_seq {
                report
                    .problems
                    .push(format!("board {id}: post {expected_seq} is missing"));
            }
            let fields: Vec<&str> = (2..11).map(|i| row.get::<_, &str>(i)).collect();
            let hash = chain(&previous, &fields);
            if stored(row, 11) != Some(previous) {
                report.problems.push(format!(
                    "board {id}: post {seq} does not follow post {}",
                    seq - 1
                ));
            }
            if stored(row, 12) != Some(hash) {
                report.problems.push(format!(
                    "board {id}: post {seq} was changed after it was written"
                ));
            }
            heads.insert(id, (seq, hash));
            previous = hash;
            expected_seq = seq + 1;
            report.board_posts += 1;
            cursor = (id, seq);
        }
    }
    for row in client
        .query("SELECT id, seq, head FROM boards ORDER BY id", &[])
        .await?
    {
        let id: Uuid = row.get(0);
        let recorded = (row.get::<_, i64>(1), stored(&row, 2));
        let computed = heads.get(&id).copied().unwrap_or((0, GENESIS));
        if recorded != (computed.0, Some(computed.1)) {
            report.problems.push(format!(
                "board {id}: its recorded head does not match its posts"
            ));
        }
        report.boards += 1;
    }
    Ok(())
}

/// Each redaction of a post's text follows the one before it; the first
/// starts from the digest the post was written with.
async fn verify_board_redactions(client: &impl GenericClient, report: &mut Report) -> Result<()> {
    let mut post: Option<(Uuid, i64)> = None;
    let mut expected = (1i32, None::<[u8; 32]>);
    for row in client
        .query(
            "SELECT r.board_id, r.seq, r.ordinal, r.from_sha256, r.to_sha256, p.text_sha256
               FROM board_post_redactions r
               JOIN board_posts p ON p.board_id = r.board_id AND p.seq = r.seq
              ORDER BY r.board_id, r.seq, r.ordinal",
            &[],
        )
        .await?
    {
        let (id, seq, ordinal): (Uuid, i64, i32) = (row.get(0), row.get(1), row.get(2));
        if post != Some((id, seq)) {
            post = Some((id, seq));
            expected = (1, stored(&row, 5));
        }
        if ordinal != expected.0 || stored(&row, 3) != expected.1 {
            report.problems.push(format!(
                "board {id}: post {seq} redaction {ordinal} does not follow the one before"
            ));
        }
        expected = (ordinal + 1, stored(&row, 4));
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

//! Post-turn observations derived from the thread journal, never on the run path.

use deadpool_postgres::Pool;
use serde::Serialize;
use uuid::Uuid;

use crate::db::GenericClient;
use crate::{Error, Result};

const DETECTOR_VERSION: i32 = 1;
const BATCH_SIZE: i64 = 500;

/// Work performed by one bounded scanner transaction.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct ScanBatch {
    pub events: usize,
    pub terminals: usize,
    pub unpaired: usize,
}

/// Scan a bounded range of one machine's committed journal events.
///
/// The checkpoint, observations and flags commit together. The evaluator does
/// not lock a thread or its machine counter. Concurrent workers skip a claimed
/// evaluator checkpoint and can process different machines.
pub async fn scan_batch(pool: &Pool) -> Result<ScanBatch> {
    let mut client = pool.get().await?;
    let tx = client.transaction().await?;
    GenericClient::execute(
        &tx,
        "INSERT INTO thread_triage_checkpoints (machine_id)
         SELECT machine_id FROM machine_event_counters ON CONFLICT DO NOTHING",
        &[],
    )
    .await?;
    let Some(checkpoint) = GenericClient::query_opt(
        &tx,
        "SELECT c.machine_id, c.machine_seq FROM thread_triage_checkpoints c
         JOIN machine_event_counters m ON m.machine_id = c.machine_id
         WHERE c.machine_seq < m.seq
         ORDER BY c.last_polled_at, c.machine_id FOR UPDATE OF c SKIP LOCKED LIMIT 1",
        &[],
    )
    .await?
    else {
        tx.commit().await?;
        return Ok(ScanBatch::default());
    };
    let machine: Uuid = checkpoint.get(0);
    let from: i64 = checkpoint.get(1);
    let events = GenericClient::query(
        &tx,
        "SELECT thread_id, seq, machine_seq, kind FROM thread_events
         WHERE machine_id = $1 AND machine_seq > $2 ORDER BY machine_seq LIMIT $3",
        &[&machine, &from, &BATCH_SIZE],
    )
    .await?;
    let mut result = ScanBatch {
        events: events.len(),
        ..ScanBatch::default()
    };
    let mut last = from;
    for event in events {
        let thread: Uuid = event.get(0);
        let seq: i64 = event.get(1);
        last = event.get(2);
        let kind: &str = event.get(3);
        if matches!(
            kind,
            "turn.completed" | "turn.failed" | "turn.cancelled" | "turn.stopped"
        ) {
            result.terminals += 1;
            if !scan_terminal(&tx, thread, seq).await? {
                result.unpaired += 1;
            }
        }
    }
    GenericClient::execute(
        &tx,
        "UPDATE thread_triage_checkpoints SET machine_seq = $2, last_polled_at = clock_timestamp()
         WHERE machine_id = $1",
        &[&machine, &last],
    )
    .await?;
    tx.commit().await?;
    Ok(result)
}

async fn scan_terminal(tx: &impl GenericClient, thread: Uuid, terminal: i64) -> Result<bool> {
    // The closest lifecycle boundary has to be a start, not an earlier end.
    let boundary = tx.query_opt(
        "SELECT seq, kind FROM thread_events WHERE thread_id = $1 AND seq < $2
         AND kind IN ('turn.started','turn.completed','turn.failed','turn.cancelled','turn.stopped','command.result')
         ORDER BY seq DESC LIMIT 1", &[&thread, &terminal]).await?;
    let start = boundary.and_then(|row| {
        let boundary_kind: &str = row.get(1);
        (boundary_kind == "turn.started").then(|| row.get::<_, i64>(0))
    });
    let status = if start.is_some() {
        "scanned"
    } else {
        "unpaired"
    };
    tx.execute(
        "INSERT INTO thread_triage_scans (thread_id, terminal_seq, turn_seq, detector_version, status)
         VALUES ($1,$2,$3,$4,$5) ON CONFLICT DO NOTHING",
        &[&thread, &terminal, &start, &DETECTOR_VERSION, &status]).await?;
    let Some(start) = start else { return Ok(false) };

    tx.execute(
        "INSERT INTO thread_triage_flags
           (thread_id, terminal_seq, detector_version, signal, evidence_seq)
         SELECT $1, $3, $4,
            CASE WHEN kind = 'tool.result' THEN 'tool_error'
                 WHEN kind = 'verify.failed' THEN 'verify_failed' ELSE replace(kind, '.', '_') END, seq
         FROM thread_events WHERE thread_id = $1 AND seq > $2 AND seq <= $3
           AND ((kind = 'tool.result' AND (payload->'is_error' = 'true'::jsonb OR payload->>'state' = 'failed'))
             OR kind = 'verify.failed' OR (seq = $3 AND kind IN ('turn.failed','turn.cancelled','turn.stopped')))
         ON CONFLICT DO NOTHING", &[&thread, &start, &terminal, &DETECTOR_VERSION]).await?;
    // The later reply must follow the earlier result: parallel calls are not retries.
    tx.execute(
        "INSERT INTO thread_triage_flags
           (thread_id, terminal_seq, detector_version, signal, evidence_seq, subject_call_id, related_seq)
         SELECT $1, $3, $4, 'same_tool_retry', later.reply_seq, later.call_id, prior.seq
         FROM thread_tool_calls later
         JOIN LATERAL (
           SELECT r.seq FROM thread_tool_calls earlier
           JOIN thread_events r ON r.thread_id = earlier.thread_id
             AND r.kind = 'tool.result' AND r.payload->>'call_id' = earlier.call_id
           WHERE earlier.thread_id = later.thread_id AND earlier.run_seq = later.run_seq
             AND earlier.tool = later.tool AND earlier.arguments = later.arguments
             AND NOT EXISTS (
               SELECT 1 FROM redaction_records rr
               WHERE rr.table_name = 'thread_tool_calls' AND rr.key ? 'thread_id'
                 AND rr.key->>'thread_id' = earlier.thread_id::text
                 AND rr.key->>'call_id' IN (earlier.call_id, later.call_id)
             )
             AND earlier.reply_seq > $2 AND earlier.reply_seq < later.reply_seq
             AND r.seq > earlier.reply_seq AND r.seq < later.reply_seq
           ORDER BY r.seq DESC LIMIT 1
         ) prior ON true
         WHERE later.thread_id = $1 AND later.run_seq = $2
           AND later.reply_seq > $2 AND later.reply_seq < $3
         ON CONFLICT DO NOTHING",
        &[&thread, &start, &terminal, &DETECTOR_VERSION],
    )
    .await?;
    Ok(true)
}

/// Per-team UTC weekly counts. Signal counts overlap.
#[derive(Debug, Serialize, PartialEq, Eq)]
pub struct WeeklyReport {
    pub team: String,
    pub week: String,
    pub detector_version: i32,
    pub provisional: bool,
    pub eligible_turns: i64,
    pub flagged_turns: i64,
    pub flagged_threads: i64,
    pub tool_error: i64,
    pub same_tool_retry: i64,
    pub verify_failed: i64,
    pub turn_failed: i64,
    pub turn_cancelled: i64,
    pub turn_stopped: i64,
    pub unpaired: i64,
    pub stale_flags: i64,
}

/// Read the report for a UTC Monday, failing for an invalid date or team.
pub async fn weekly_report(pool: &Pool, team: &str, week: &str) -> Result<WeeklyReport> {
    let date: jiff::civil::Date = week
        .parse()
        .map_err(|_| Error::Invalid("week must be a YYYY-MM-DD Monday".into()))?;
    if week != date.to_string() || date.weekday() != jiff::civil::Weekday::Monday {
        return Err(Error::Invalid("week must be a YYYY-MM-DD Monday".into()));
    }
    let client = pool.get().await?;
    let row = GenericClient::query_opt(&*client, r#"
        WITH target AS (SELECT id FROM teams WHERE slug = $1),
        scans AS (
          SELECT s.* FROM thread_triage_scans s JOIN threads t ON t.id=s.thread_id
          JOIN target ON target.id=t.team_id
          JOIN thread_events e ON e.thread_id=s.thread_id AND e.seq=s.terminal_seq
          WHERE s.detector_version=$3 AND e.at >= ($2::text::date::timestamp AT TIME ZONE 'UTC')
            AND e.at < (($2::text::date + 7)::timestamp AT TIME ZONE 'UTC')
        ), flags AS (
          SELECT f.*, EXISTS (
            SELECT 1 FROM thread_event_redactions r
            WHERE r.thread_id=f.thread_id AND (r.seq=f.evidence_seq OR r.seq=f.related_seq
              OR (f.signal='same_tool_retry' AND r.seq > s.turn_seq AND r.seq < f.evidence_seq))
          ) OR (f.signal='same_tool_retry' AND EXISTS (
            SELECT 1 FROM thread_tool_calls c JOIN redaction_records rr
              ON rr.table_name='thread_tool_calls' AND rr.key ? 'thread_id'
             AND rr.key->>'thread_id'=c.thread_id::text AND rr.key->>'call_id'=c.call_id
            WHERE c.thread_id=f.thread_id AND c.run_seq=s.turn_seq AND c.reply_seq <= f.evidence_seq
          )) AS stale
          FROM thread_triage_flags f JOIN scans s USING (thread_id, terminal_seq, detector_version)
          WHERE s.status='scanned'
        )
        SELECT (SELECT count(*) FROM scans WHERE status='scanned'),
          count(DISTINCT (f.thread_id, f.terminal_seq)) FILTER (WHERE NOT f.stale),
          count(DISTINCT f.thread_id) FILTER (WHERE NOT f.stale),
          count(DISTINCT f.thread_id) FILTER (WHERE NOT f.stale AND f.signal='tool_error'),
          count(DISTINCT f.thread_id) FILTER (WHERE NOT f.stale AND f.signal='same_tool_retry'),
          count(DISTINCT f.thread_id) FILTER (WHERE NOT f.stale AND f.signal='verify_failed'),
          count(DISTINCT f.thread_id) FILTER (WHERE NOT f.stale AND f.signal='turn_failed'),
          count(DISTINCT f.thread_id) FILTER (WHERE NOT f.stale AND f.signal='turn_cancelled'),
          count(DISTINCT f.thread_id) FILTER (WHERE NOT f.stale AND f.signal='turn_stopped'),
          (SELECT count(*) FROM scans WHERE status='unpaired'),
          count(*) FILTER (WHERE f.stale),
          EXISTS(SELECT 1 FROM machine_event_counters m LEFT JOIN thread_triage_checkpoints c USING(machine_id)
                 WHERE coalesce(c.machine_seq, 0) < m.seq)
        FROM target LEFT JOIN flags f ON true GROUP BY target.id
    "#, &[&team, &week, &DETECTOR_VERSION]).await?
        .ok_or_else(|| Error::NotFound(format!("team {team:?}")))?;
    Ok(WeeklyReport {
        team: team.to_owned(),
        week: week.to_owned(),
        detector_version: DETECTOR_VERSION,
        eligible_turns: row.get(0),
        flagged_turns: row.get(1),
        flagged_threads: row.get(2),
        tool_error: row.get(3),
        same_tool_retry: row.get(4),
        verify_failed: row.get(5),
        turn_failed: row.get(6),
        turn_cancelled: row.get(7),
        turn_stopped: row.get(8),
        unpaired: row.get(9),
        stale_flags: row.get(10),
        provisional: row.get(11),
    })
}

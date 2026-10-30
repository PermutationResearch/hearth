//! Papercuts (Threads plan T-D12): friction worth fixing in the platform —
//! the image, a tool, the docs — rather than with more prompt rules. The
//! agent records what it notices with the `papercut` tool; the control plane
//! records what it sees on its own (a failed SSH connection, an edit that
//! matched twice, output cut at the cap). Sightings of the same thing are
//! counted on one row per team; each is kept as an append-only occurrence.

use serde_json::{Value, json};
use uuid::Uuid;

use crate::db::GenericClient;
use crate::{Error, Result};

pub const CATEGORIES: [&str; 6] = ["tool", "environment", "docs", "access", "model", "other"];
const DETAIL_CHARS: usize = 2000;

/// One sighting.
#[derive(Clone, Debug)]
pub struct Sighting<'a> {
    pub team: Uuid,
    pub machine: Option<Uuid>,
    pub thread: Option<Uuid>,
    /// The journal event it relates to, if any.
    pub seq: Option<i64>,
    /// What kind of friction: `ssh`, `edit_no_match`, `output_cut`, …, or
    /// `agent` for what the agent reported.
    pub kind: &'a str,
    pub category: &'a str,
    pub summary: &'a str,
    pub detail: &'a str,
    pub by_agent: bool,
}

/// Record a sighting: a new papercut, or one more occurrence of a known one
/// (which reopens it if it was resolved). Returns the papercut's id.
pub async fn record(client: &impl GenericClient, s: Sighting<'_>) -> Result<i64> {
    if !CATEGORIES.contains(&s.category) {
        return Err(Error::Invalid(format!(
            "papercut category must be one of {}",
            CATEGORIES.join(", ")
        )));
    }
    let summary: String = s.summary.trim().chars().take(500).collect();
    if summary.is_empty() {
        return Err(Error::Invalid("a papercut needs a summary".into()));
    }
    let detail: String = s.detail.chars().take(DETAIL_CHARS).collect();
    let row = client
        .query_one(
            "WITH aggregate AS (
               INSERT INTO papercuts (team_id, kind, category, summary, fingerprint)
               VALUES ($1, $2, $3, $4, $5)
               ON CONFLICT (team_id, kind, fingerprint) DO UPDATE
                 SET occurrences = papercuts.occurrences + 1,
                     last_seen = clock_timestamp(),
                     reopened = papercuts.reopened
                                + CASE WHEN papercuts.resolved_at IS NULL THEN 0 ELSE 1 END,
                     resolved_at = NULL, resolved_by = NULL, resolution_note = NULL
               RETURNING id
             )
             INSERT INTO papercut_occurrences (papercut_id, thread_id, machine_id, seq, by_agent, detail)
             SELECT id, $6, $7, $8, $9, $10 FROM aggregate RETURNING papercut_id",
            &[
                &s.team,
                &s.kind,
                &s.category,
                &summary,
                &fingerprint(&summary),
                &s.thread,
                &s.machine,
                &s.seq,
                &s.by_agent,
                &detail,
            ],
        )
        .await?;
    Ok(row.get(0))
}

/// The team's papercuts, most recently seen first; open ones only unless
/// `all`.
pub async fn list(client: &impl GenericClient, team: Uuid, all: bool) -> Result<Vec<Value>> {
    Ok(client
        .query(
            "SELECT p.id, p.kind, p.category, p.summary, p.occurrences, p.reopened,
                    extract(epoch FROM p.first_seen)::bigint, extract(epoch FROM p.last_seen)::bigint,
                    extract(epoch FROM p.resolved_at)::bigint, u.email, p.resolution_note,
                    (SELECT o.detail FROM papercut_occurrences o WHERE o.papercut_id = p.id
                      ORDER BY o.id DESC LIMIT 1),
                    (SELECT o.thread_id FROM papercut_occurrences o WHERE o.papercut_id = p.id
                      ORDER BY o.id DESC LIMIT 1)
               FROM papercuts p LEFT JOIN users u ON u.id = p.resolved_by
              WHERE p.team_id = $1 AND ($2 OR p.resolved_at IS NULL)
              ORDER BY p.last_seen DESC, p.id DESC LIMIT 500",
            &[&team, &all],
        )
        .await?
        .iter()
        .map(|r| {
            json!({
                "id": r.get::<_, i64>(0),
                "kind": r.get::<_, String>(1),
                "category": r.get::<_, String>(2),
                "summary": r.get::<_, String>(3),
                "occurrences": r.get::<_, i64>(4),
                "reopened": r.get::<_, i32>(5),
                "first_seen_unix": r.get::<_, i64>(6),
                "last_seen_unix": r.get::<_, i64>(7),
                "resolved_at_unix": r.get::<_, Option<i64>>(8),
                "resolved_by": r.get::<_, Option<String>>(9),
                "resolution_note": r.get::<_, Option<String>>(10),
                "last_detail": r.get::<_, Option<String>>(11),
                "last_thread": r.get::<_, Option<Uuid>>(12),
            })
        })
        .collect())
}

/// Resolve a papercut with a note on the fix. A later sighting reopens it.
pub async fn resolve(
    client: &impl GenericClient,
    team: Uuid,
    id: i64,
    by: Uuid,
    note: &str,
) -> Result<()> {
    let note = note.trim();
    if note.is_empty() {
        return Err(Error::Invalid("say what fixed it".into()));
    }
    let n = client
        .execute(
            "UPDATE papercuts SET resolved_at = clock_timestamp(), resolved_by = $3, resolution_note = $4
              WHERE id = $1 AND team_id = $2 AND resolved_at IS NULL",
            &[&id, &team, &by, &note],
        )
        .await?;
    if n == 0 {
        return Err(Error::NotFound(format!(
            "no open papercut {id} in this team"
        )));
    }
    Ok(())
}

/// The same friction, whatever the numbers and spacing: lower case, digit
/// runs as `#`, single spaces.
pub fn fingerprint(summary: &str) -> String {
    let mut out = String::new();
    let mut in_digits = false;
    let mut in_space = false;
    for c in summary.trim().chars().flat_map(char::to_lowercase) {
        if c.is_ascii_digit() {
            if !in_digits {
                out.push('#');
            }
            in_digits = true;
            in_space = false;
        } else if c.is_whitespace() {
            if !in_space {
                out.push(' ');
            }
            in_space = true;
            in_digits = false;
        } else {
            out.push(c);
            in_space = false;
            in_digits = false;
        }
    }
    out.chars().take(200).collect()
}

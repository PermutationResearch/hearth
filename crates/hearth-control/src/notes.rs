//! Curated notes (docs/plans/notes.md, phase 1): short entries a team's
//! admins keep for every thread of the team, and entries one person keeps for
//! the threads they start. A thread is given the block once, as it is
//! created (`thread_notes`, migration 41): a note added later reaches the
//! next thread, so a thread's prompt prefix never changes under it.

use serde_json::{Value, json};
use tokio_postgres::GenericClient;
use tokio_postgres::error::SqlState;
use uuid::Uuid;

use crate::{Error, Result};

/// Characters one entry may hold.
pub const ENTRY_MAX: usize = 300;
/// Characters all of one team's active entries may hold together.
pub const TEAM_CAP: usize = 2200;
/// Characters all of one person's active entries may hold together.
pub const PERSON_CAP: usize = 1375;

const TEAM_HEADER: &str = "Notes your team keeps (people accepted them; they may be out of date):";
const PERSON_HEADER: &str = "Notes about how the person you act for likes to work (they wrote them; they may be out of date):";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Team,
    Person,
}

impl Kind {
    pub fn name(self) -> &'static str {
        match self {
            Kind::Team => "team",
            Kind::Person => "person",
        }
    }

    pub fn cap(self) -> usize {
        match self {
            Kind::Team => TEAM_CAP,
            Kind::Person => PERSON_CAP,
        }
    }

    fn owner_column(self) -> &'static str {
        match self {
            Kind::Team => "team_id",
            Kind::Person => "person_id",
        }
    }
}

/// An entry as written: trimmed, 1 to [`ENTRY_MAX`] characters, one line. A
/// line break would let an entry pose as a header of the block.
pub fn check_entry(text: &str) -> Result<String> {
    let text = text.trim();
    if text.is_empty() || text.chars().count() > ENTRY_MAX {
        return Err(Error::Invalid(format!(
            "a note has 1 to {ENTRY_MAX} characters"
        )));
    }
    if text.chars().any(char::is_control) {
        return Err(Error::Invalid(
            "a note is one line, with no control characters".into(),
        ));
    }
    Ok(text.to_owned())
}

/// The active entries of one team's or one person's notes, oldest first:
/// (id, text).
async fn entries(
    client: &impl GenericClient,
    kind: Kind,
    owner: Uuid,
) -> Result<Vec<(i64, String)>> {
    Ok(client
        .query(
            &format!(
                "SELECT id, text FROM notes
                  WHERE kind = $1 AND {} = $2 AND removed_at IS NULL
                  ORDER BY created_at, id",
                kind.owner_column()
            ),
            &[&kind.name(), &owner],
        )
        .await?
        .iter()
        .map(|r| (r.get(0), r.get(1)))
        .collect())
}

/// The block a thread of `team` started by `person` begins with, or `None`
/// when neither keeps notes.
pub async fn block(
    client: &impl GenericClient,
    team: Uuid,
    person: Uuid,
) -> Result<Option<String>> {
    let team = entries(client, Kind::Team, team).await?;
    let person = entries(client, Kind::Person, person).await?;
    Ok(render(&team, &person))
}

/// Render the block from active entries; `None` when there are none.
pub fn render(team: &[(i64, String)], person: &[(i64, String)]) -> Option<String> {
    let mut parts = Vec::new();
    for (header, entries) in [(TEAM_HEADER, team), (PERSON_HEADER, person)] {
        if entries.is_empty() {
            continue;
        }
        let mut part = header.to_owned();
        for (_, text) in entries {
            part.push_str("\n- ");
            part.push_str(text);
        }
        parts.push(part);
    }
    (!parts.is_empty()).then(|| parts.join("\n\n"))
}

/// One kind's notes as listed: the entries and the characters they use of
/// the cap.
pub async fn listing(client: &impl GenericClient, kind: Kind, owner: Uuid) -> Result<Value> {
    let rows = client
        .query(
            &format!(
                "SELECT n.id, n.text, extract(epoch FROM n.created_at)::bigint,
                        coalesce(u.display_name, u.email)
                   FROM notes n LEFT JOIN users u ON u.id = n.created_by
                  WHERE n.kind = $1 AND n.{} = $2 AND n.removed_at IS NULL
                  ORDER BY n.created_at, n.id",
                kind.owner_column()
            ),
            &[&kind.name(), &owner],
        )
        .await?;
    let mut used = 0;
    let notes: Vec<Value> = rows
        .iter()
        .map(|r| {
            let text: String = r.get(1);
            used += text.chars().count();
            json!({"id": r.get::<_, i64>(0), "text": text,
                   "created_at_unix": r.get::<_, i64>(2),
                   "created_by": r.get::<_, Option<String>>(3)})
        })
        .collect();
    Ok(json!({"kind": kind.name(), "cap": kind.cap(), "used": used, "notes": notes}))
}

/// Add an entry; the database refuses one that would put the owner's
/// entries over the cap (migration 41's trigger).
pub async fn add(
    client: &impl GenericClient,
    kind: Kind,
    owner: Uuid,
    text: &str,
    by: Option<Uuid>,
) -> Result<i64> {
    let row = client
        .query_one(
            &format!(
                "INSERT INTO notes (kind, {}, text, created_by) VALUES ($1, $2, $3, $4) RETURNING id",
                kind.owner_column()
            ),
            &[&kind.name(), &owner, &text, &by],
        )
        .await
        .map_err(|e| match e.code() {
            Some(code) if *code == SqlState::CHECK_VIOLATION => Error::Conflict(
                e.as_db_error()
                    .map_or_else(|| e.to_string(), |d| d.message().to_owned()),
            ),
            _ => Error::from(e),
        })?;
    Ok(row.get(0))
}

/// Remove an active entry of this owner, or say there is none.
pub async fn remove(
    client: &impl GenericClient,
    kind: Kind,
    owner: Uuid,
    id: i64,
    by: Option<Uuid>,
) -> Result<()> {
    let n = client
        .execute(
            &format!(
                "UPDATE notes SET removed_at = clock_timestamp(), removed_by = $4
                  WHERE id = $1 AND kind = $2 AND {} = $3 AND removed_at IS NULL",
                kind.owner_column()
            ),
            &[&id, &kind.name(), &owner, &by],
        )
        .await?;
    if n == 0 {
        return Err(Error::NotFound(format!("no {} note {id}", kind.name())));
    }
    Ok(())
}

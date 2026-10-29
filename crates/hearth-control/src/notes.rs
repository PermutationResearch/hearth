//! Curated notes (docs/plans/notes.md, phase 1): short entries a team's
//! admins keep for every thread of the team, and entries one person keeps for
//! the threads they start. A thread is given the block once, as it is
//! created (`thread_notes`, migration 41): a note added later reaches the
//! next thread, so a thread's prompt prefix never changes under it.

use serde_json::{Value, json};
use tokio_postgres::error::SqlState;
use uuid::Uuid;

use crate::db::GenericClient;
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

/// How a team note was judged before it is added (docs/plans/notes.md, the
/// eval gate): a passing `hold` run of one of the team's eval suites, or
/// none because the team keeps no suite with cases. Only the gate makes one
/// (`Threads::team_note_check`), for one text, and adding the note checks
/// it is for that text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TeamNoteCheck {
    pub(crate) text: String,
    pub(crate) run: Option<Uuid>,
}

impl TeamNoteCheck {
    /// The `hold` run that judged it; `None` when it is unevaluated.
    pub fn run(&self) -> Option<Uuid> {
        self.run
    }
}

/// `block` (a thread's notes, as `render` wrote them) with one more team
/// entry: what an eval's candidate sends when it tests a note.
pub fn with_team_entry(block: Option<&str>, text: &str) -> String {
    let entry = format!("\n- {text}");
    match block {
        None => format!("{TEAM_HEADER}{entry}"),
        Some(block) if block.starts_with(TEAM_HEADER) => match block.find("\n\n") {
            Some(end) => format!("{}{entry}{}", &block[..end], &block[end..]),
            None => format!("{block}{entry}"),
        },
        Some(block) => format!("{TEAM_HEADER}{entry}\n\n{block}"),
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
                        coalesce(u.display_name, u.email), n.evaluated, n.eval_run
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
            // A team note added before the gate was never judged.
            let evaluated = match kind {
                Kind::Team => Some(
                    r.get::<_, Option<String>>(4)
                        .unwrap_or_else(|| "unevaluated".into()),
                ),
                Kind::Person => None,
            };
            json!({"id": r.get::<_, i64>(0), "text": text,
                   "created_at_unix": r.get::<_, i64>(2),
                   "created_by": r.get::<_, Option<String>>(3),
                   "evaluated": evaluated,
                   "eval_run": r.get::<_, Option<Uuid>>(5)})
        })
        .collect();
    Ok(json!({"kind": kind.name(), "cap": kind.cap(), "used": used, "notes": notes}))
}

/// Add an entry; the database refuses one that would put the owner's
/// entries over the cap (migration 41's trigger). A team entry needs the
/// eval gate's check for this very text; a person entry needs none.
pub async fn add(
    client: &impl GenericClient,
    kind: Kind,
    owner: Uuid,
    text: &str,
    by: Option<Uuid>,
    check: Option<&TeamNoteCheck>,
) -> Result<i64> {
    let (evaluated, run) = match (kind, check) {
        (Kind::Team, Some(check)) if check.text == text => (
            Some(if check.run.is_some() {
                "verdict"
            } else {
                "unevaluated"
            }),
            check.run,
        ),
        (Kind::Team, _) => {
            return Err(Error::Internal(
                "a team note is added only with the eval gate's check of its text".into(),
            ));
        }
        (Kind::Person, _) => (None, None),
    };
    let row = client
        .query_one(
            &format!(
                "INSERT INTO notes (kind, {}, text, created_by, evaluated, eval_run)
                 VALUES ($1, $2, $3, $4, $5, $6) RETURNING id",
                kind.owner_column()
            ),
            &[&kind.name(), &owner, &text, &by, &evaluated, &run],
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

// ---- proposals (phase 2) --------------------------------------------------

/// Proposals one thread may make: a manipulated agent cannot fill an inbox.
pub const PROPOSALS_PER_THREAD: i64 = 5;

impl Kind {
    fn parse(kind: &str) -> Option<Kind> {
        match kind {
            "team" => Some(Kind::Team),
            "person" => Some(Kind::Person),
            _ => None,
        }
    }
}

/// A proposal as the `note` tool made it.
pub struct Proposed {
    pub id: i64,
    pub kind: Kind,
    /// What it proposes, in words, for the people who decide it.
    pub summary: String,
}

/// The active entry of these notes whose text is `entry`, the oldest when
/// two are the same.
async fn entry_by_text(
    client: &impl GenericClient,
    kind: Kind,
    owner: Uuid,
    entry: &str,
) -> Result<Option<i64>> {
    Ok(client
        .query_opt(
            &format!(
                "SELECT id FROM notes
                  WHERE kind = $1 AND {} = $2 AND removed_at IS NULL AND text = $3
                  ORDER BY created_at, id LIMIT 1",
                kind.owner_column()
            ),
            &[&kind.name(), &owner, &entry.trim()],
        )
        .await?
        .map(|r| r.get(0)))
}

/// Record a proposal from thread `thread` (of `team`, started by
/// `starter`), made by its call `call_id` in reply `seq`. The inner `Err`
/// is what the agent is told when the arguments do not make a proposal;
/// nothing is written then.
#[allow(clippy::too_many_arguments)]
pub async fn propose(
    client: &impl GenericClient,
    team: Uuid,
    starter: Uuid,
    thread: Uuid,
    call_id: &str,
    seq: i64,
    args: &Value,
) -> Result<std::result::Result<Proposed, String>> {
    let text_arg = |name: &str| args.get(name).and_then(Value::as_str);
    let Some(kind) = text_arg("kind").and_then(Kind::parse) else {
        return Ok(Err("kind is `team` or `person`".into()));
    };
    let owner = match kind {
        Kind::Team => team,
        Kind::Person => starter,
    };
    let op = text_arg("op").unwrap_or("");
    let text = match op {
        "add" | "replace" => match text_arg("text").map(check_entry) {
            Some(Ok(text)) => Some(text),
            Some(Err(why)) => return Ok(Err(why.message().to_owned())),
            None => return Ok(Err(format!("{op} needs the entry's new `text`"))),
        },
        "remove" => None,
        _ => return Ok(Err("op is `add`, `replace` or `remove`".into())),
    };
    let target = match op {
        "replace" | "remove" => {
            let Some(entry) = text_arg("entry") else {
                return Ok(Err(format!(
                    "{op} needs `entry`: the entry's text as your notes show it"
                )));
            };
            match entry_by_text(client, kind, owner, entry).await? {
                Some(id) => Some((id, entry.trim().to_owned())),
                None => {
                    return Ok(Err(format!(
                        "no {} note reads exactly that now; it may have been removed",
                        kind.name()
                    )));
                }
            }
        }
        _ => None,
    };
    let made: i64 = client
        .query_one(
            "SELECT count(*) FROM note_proposals WHERE thread_id = $1",
            &[&thread],
        )
        .await?
        .get(0);
    if made >= PROPOSALS_PER_THREAD {
        return Ok(Err(format!(
            "this thread has proposed {PROPOSALS_PER_THREAD} note changes already; \
             a person decides those first"
        )));
    }
    let person = (kind == Kind::Person).then_some(starter);
    let target_id = target.as_ref().map(|(id, _)| *id);
    let id: i64 = client
        .query_one(
            "INSERT INTO note_proposals (kind, team_id, person_id, op, target_id, text, thread_id,
                                         call_id, seq)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9) RETURNING id",
            &[
                &kind.name(),
                &team,
                &person,
                &op,
                &target_id,
                &text,
                &thread,
                &call_id,
                &seq,
            ],
        )
        .await?
        .get(0);
    let summary = match (op, &text, &target) {
        ("add", Some(text), _) => format!("Add: {text}"),
        ("replace", Some(text), Some((_, old))) => format!("Replace \"{old}\" with: {text}"),
        (_, _, Some((_, old))) => format!("Remove: {old}"),
        _ => String::new(),
    };
    Ok(Ok(Proposed { id, kind, summary }))
}

/// The proposals still waiting for a decision: a team's, or one person's.
pub async fn proposals(client: &impl GenericClient, kind: Kind, owner: Uuid) -> Result<Vec<Value>> {
    let column = match kind {
        Kind::Team => "team_id",
        Kind::Person => "person_id",
    };
    Ok(client
        .query(
            &format!(
                "SELECT p.id, p.op, p.text, p.target_id, n.text, n.removed_at IS NULL,
                        p.thread_id, t.title, p.seq, extract(epoch FROM p.proposed_at)::bigint
                   FROM note_proposals p
                   JOIN threads t ON t.id = p.thread_id
                   LEFT JOIN notes n ON n.id = p.target_id
                  WHERE p.kind = $1 AND p.{column} = $2 AND p.state = 'proposed'
                  ORDER BY p.proposed_at, p.id"
            ),
            &[&kind.name(), &owner],
        )
        .await?
        .iter()
        .map(|r| {
            let target = r.get::<_, Option<i64>>(3).map(|id| {
                json!({"id": id, "text": r.get::<_, Option<String>>(4),
                       "active": r.get::<_, Option<bool>>(5)})
            });
            json!({
                "id": r.get::<_, i64>(0),
                "op": r.get::<_, String>(1),
                "text": r.get::<_, Option<String>>(2),
                "target": target,
                "thread": {"id": r.get::<_, Uuid>(6), "title": r.get::<_, String>(7)},
                "seq": r.get::<_, i64>(8),
                "proposed_at_unix": r.get::<_, i64>(9),
            })
        })
        .collect())
}

/// A person's decision on a proposal.
pub enum Decision {
    /// Accept, with the text as edited when the person changed it.
    Accept(Option<String>),
    Decline,
}

/// Decide proposal `id` of these notes (`kind`, `owner`), as `by`. Accepting
/// makes the change it proposes, through the same writes (and so the same
/// cap) as a person's own. Returns the entry an accepted add or replace
/// added. The caller must commit the transaction on success and roll it back
/// on error, so the lock and all changes remain atomic.
pub async fn decide(
    client: &deadpool_postgres::Transaction<'_>,
    kind: Kind,
    owner: Uuid,
    id: i64,
    decision: Decision,
    by: Option<Uuid>,
    check: Option<&TeamNoteCheck>,
) -> Result<Option<i64>> {
    let column = match kind {
        Kind::Team => "team_id",
        Kind::Person => "person_id",
    };
    let Some(row) = client
        .query_opt(
            &format!(
                "SELECT op, target_id, text, state FROM note_proposals
                  WHERE id = $1 AND kind = $2 AND {column} = $3 FOR UPDATE"
            ),
            &[&id, &kind.name(), &owner],
        )
        .await?
    else {
        return Err(Error::NotFound(format!(
            "no {} note proposal {id}",
            kind.name()
        )));
    };
    let op: String = row.get(0);
    let target: Option<i64> = row.get(1);
    let proposed: Option<String> = row.get(2);
    let state: String = row.get(3);
    if state != "proposed" {
        return Err(Error::Conflict(format!(
            "proposal {id} was {state} already"
        )));
    }
    let edited = match decision {
        Decision::Decline => {
            client
                .execute(
                    "UPDATE note_proposals SET state = 'declined', decided_by = $2,
                            decided_at = clock_timestamp()
                      WHERE id = $1",
                    &[&id, &by],
                )
                .await?;
            return Ok(None);
        }
        Decision::Accept(edited) => edited,
    };
    let text = match (op.as_str(), edited) {
        ("remove", Some(_)) => {
            return Err(Error::Invalid("removing an entry takes no text".into()));
        }
        ("remove", None) => None,
        (_, Some(edited)) => Some(check_entry(&edited)?),
        (_, None) => proposed,
    };
    if let Some(target) = target {
        remove(client, kind, owner, target, by)
            .await
            .map_err(|e| match e {
                Error::NotFound(_) => Error::Conflict(
                    "the entry this proposal is about was removed since; decline it".into(),
                ),
                other => other,
            })?;
    }
    let added = match &text {
        Some(text) => Some(add(client, kind, owner, text, by, check).await?),
        None => None,
    };
    client
        .execute(
            "UPDATE note_proposals SET state = 'accepted', decided_by = $2,
                    decided_at = clock_timestamp(), note_id = $3
              WHERE id = $1",
            &[&id, &by, &added],
        )
        .await?;
    Ok(added)
}

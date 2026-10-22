//! Notifications (docs/plans/teammates.md TM-D10): what needs or concerns a
//! person, written in the same transaction as the event it describes. One
//! unread notification per person, thread and kind: a newer one refreshes it.

use serde_json::{Value, json};
use tokio_postgres::GenericClient;
use uuid::Uuid;

use crate::Result;

/// One notification for one person.
pub struct Note {
    pub user: Uuid,
    pub team: Option<Uuid>,
    /// `approval`, `budget`, `failed`, `access`, `done`, `ask_failed`,
    /// `routine_paused`, `team_note_proposal`, `person_note_proposal`.
    pub kind: &'static str,
    pub title: String,
    pub body: String,
    pub thread: Option<Uuid>,
    pub teammate: Option<Uuid>,
    pub routine: Option<Uuid>,
}

fn clip(text: &str, chars: usize) -> String {
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if text.chars().count() <= chars {
        return text;
    }
    let mut cut: String = text.chars().take(chars - 1).collect();
    cut.push('…');
    cut
}

pub async fn notify(client: &impl GenericClient, n: Note) -> Result<()> {
    let title = clip(&n.title, 300);
    let body = clip(&n.body, 600);
    let params: [&(dyn tokio_postgres::types::ToSql + Sync); 8] = [
        &n.user,
        &n.team,
        &n.kind,
        &title,
        &body,
        &n.thread,
        &n.teammate,
        &n.routine,
    ];
    let insert = "INSERT INTO notifications (user_id, team_id, kind, title, body, thread_id,
                                              teammate_id, routine_id)
                  VALUES ($1, $2, $3, $4, $5, $6, $7, $8)";
    if n.thread.is_some() {
        client
            .execute(
                &format!(
                    "{insert}
                     ON CONFLICT (user_id, thread_id, kind) WHERE read_at IS NULL AND thread_id IS NOT NULL
                     DO UPDATE SET title = EXCLUDED.title, body = EXCLUDED.body,
                                   created_at = clock_timestamp()"
                ),
                &params,
            )
            .await?;
    } else {
        client.execute(insert, &params).await?;
    }
    Ok(())
}

/// A person's notifications, newest first (the latest 100; unread only
/// unless `all`), and how many are unread.
pub async fn list(client: &impl GenericClient, user: Uuid, all: bool) -> Result<Value> {
    let unread: i64 = client
        .query_one(
            "SELECT count(*) FROM notifications WHERE user_id = $1 AND read_at IS NULL",
            &[&user],
        )
        .await?
        .get(0);
    let items: Vec<Value> = client
        .query(
            "SELECT n.id, n.kind, n.title, n.body, n.thread_id, t.handle, n.routine_id,
                    s.slug, (SELECT m.name FROM routines r JOIN machines m ON m.id = r.machine_id
                              WHERE r.id = n.routine_id),
                    extract(epoch FROM n.created_at)::bigint, extract(epoch FROM n.read_at)::bigint
               FROM notifications n
               LEFT JOIN teammates t ON t.id = n.teammate_id
               LEFT JOIN teams s ON s.id = n.team_id
              WHERE n.user_id = $1 AND ($2 OR n.read_at IS NULL)
              ORDER BY n.id DESC LIMIT 100",
            &[&user, &all],
        )
        .await?
        .iter()
        .map(|r| {
            json!({
                "id": r.get::<_, i64>(0),
                "kind": r.get::<_, String>(1),
                "title": r.get::<_, String>(2),
                "body": r.get::<_, String>(3),
                "thread": r.get::<_, Option<Uuid>>(4),
                "teammate": r.get::<_, Option<String>>(5),
                "routine": r.get::<_, Option<Uuid>>(6),
                "team": r.get::<_, Option<String>>(7),
                "routine_machine": r.get::<_, Option<String>>(8),
                "created_at_unix": r.get::<_, i64>(9),
                "read_at_unix": r.get::<_, Option<i64>>(10),
            })
        })
        .collect();
    Ok(json!({"unread": unread, "items": items}))
}

/// Mark notifications read: these, or all of the person's unread ones.
/// Returns how many changed.
pub async fn mark_read(
    client: &impl GenericClient,
    user: Uuid,
    ids: Option<&[i64]>,
) -> Result<u64> {
    Ok(match ids {
        Some(ids) => {
            client
                .execute(
                    "UPDATE notifications SET read_at = clock_timestamp()
                      WHERE user_id = $1 AND read_at IS NULL AND id = ANY($2)",
                    &[&user, &ids],
                )
                .await?
        }
        None => {
            client
                .execute(
                    "UPDATE notifications SET read_at = clock_timestamp()
                      WHERE user_id = $1 AND read_at IS NULL",
                    &[&user],
                )
                .await?
        }
    })
}

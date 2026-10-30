//! The task graph of a machine (Threads plan T-D11): progress kept outside
//! the context window, as data the agent reads and writes. Nothing schedules
//! work from it. A task is open, done or dropped; it may be blocked by older
//! tasks and have a parent. Readiness is computed when read: open, no open
//! blocker, and not claimed by a thread that is still working. People add and
//! close tasks too (docs/plans/tasks-surface.md TS-D1).

use std::collections::{HashMap, HashSet};

use serde_json::{Value, json};
use uuid::Uuid;

use crate::db::GenericClient;
use crate::{Error, Result};

/// Thread states in which a claim holds: the thread is working, or waits
/// for a person in the middle of its work. Any other state leaves the claim
/// stale, and another thread may take it over.
const LIVE: [&str; 2] = ["running", "waiting_approval"];

/// The machine whose graph it is, and its team.
#[derive(Clone, Copy, Debug)]
pub struct Scope {
    pub machine: Uuid,
    pub team: Uuid,
}

/// Who acts: a thread of the machine (the agent), or a person.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Actor {
    Thread(Uuid),
    Person(Uuid),
}

impl Actor {
    fn thread(self) -> Option<Uuid> {
        match self {
            Actor::Thread(id) => Some(id),
            Actor::Person(_) => None,
        }
    }

    fn person(self) -> Option<Uuid> {
        match self {
            Actor::Person(id) => Some(id),
            Actor::Thread(_) => None,
        }
    }
}

pub struct NewTask<'a> {
    pub title: &'a str,
    pub detail: &'a str,
    pub blocked_by: &'a [i64],
    pub parent: Option<i64>,
}

pub async fn add(
    tx: &impl GenericClient,
    scope: Scope,
    by: Actor,
    new: NewTask<'_>,
) -> Result<i64> {
    let title = new.title.trim();
    if title.is_empty() || title.chars().count() > 200 {
        return Err(Error::Invalid(
            "a task title has 1 to 200 characters".into(),
        ));
    }
    if new.detail.chars().count() > 4000 {
        return Err(Error::Invalid(
            "a task's detail has at most 4,000 characters".into(),
        ));
    }
    let mut refs: Vec<i64> = new.blocked_by.to_vec();
    refs.extend(new.parent);
    for id in &refs {
        open_or_closed(tx, scope, *id).await?;
    }
    let id: i64 = tx
        .query_one(
            "INSERT INTO machine_tasks (machine_id, team_id, title, detail, parent_id,
                                        created_by_thread, created_by_user)
             VALUES ($1, $2, $3, $4, $5, $6, $7) RETURNING id",
            &[
                &scope.machine,
                &scope.team,
                &title,
                &new.detail,
                &new.parent,
                &by.thread(),
                &by.person(),
            ],
        )
        .await?
        .get(0);
    let mut blockers = new.blocked_by.to_vec();
    blockers.sort_unstable();
    blockers.dedup();
    for blocker in &blockers {
        tx.execute(
            "INSERT INTO task_links (task_id, blocked_by) VALUES ($1, $2)",
            &[&id, blocker],
        )
        .await?;
    }
    event(
        tx,
        id,
        "created",
        by.thread(),
        by.person(),
        json!({"blocked_by": blockers, "parent": new.parent}),
    )
    .await?;
    Ok(id)
}

/// Tasks this thread could take now, oldest first.
pub async fn ready(client: &impl GenericClient, scope: Scope, thread: Uuid) -> Result<Vec<Value>> {
    Ok(client
        .query(
            "SELECT t.id, t.title, t.parent_id, t.claimed_by
               FROM machine_tasks t LEFT JOIN threads c ON c.id = t.claimed_by
              WHERE t.machine_id = $1 AND t.status = 'open'
                AND NOT EXISTS (SELECT 1 FROM fleet_items f WHERE f.task_id=t.id AND f.state NOT IN ('cancelled','failed','integrated'))
                AND NOT EXISTS (SELECT 1 FROM task_links l JOIN machine_tasks b ON b.id = l.blocked_by
                                 WHERE l.task_id = t.id AND b.status = 'open')
                AND (t.claimed_by IS NULL OR t.claimed_by = $2 OR NOT (c.state = ANY($3)))
              ORDER BY t.id",
            &[&scope.machine, &thread, &LIVE.as_slice()],
        )
        .await?
        .iter()
        .map(|r| {
            json!({
                "id": r.get::<_, i64>(0),
                "title": r.get::<_, String>(1),
                "parent": r.get::<_, Option<i64>>(2),
                "mine": r.get::<_, Option<Uuid>>(3) == Some(thread),
            })
        })
        .collect())
}

/// Take a task for this thread. Refused while another thread that is still
/// working holds it, or while a blocker is open.
pub async fn claim(tx: &impl GenericClient, scope: Scope, thread: Uuid, id: i64) -> Result<()> {
    let task = locked(tx, scope, id).await?;
    if fleet_managed(tx, id).await? {
        return Err(Error::Conflict("fleet coordinator owns this task".into()));
    }
    if task.status != "open" {
        return Err(Error::Conflict(format!("task #{id} is {}", task.status)));
    }
    if task.claimed_by == Some(thread) {
        return Ok(());
    }
    if let Some(holder) = live_holder(tx, &task).await? {
        return Err(Error::Conflict(format!(
            "task #{id} is claimed by thread {holder}, which is still working on it"
        )));
    }
    let blockers = open_blockers(tx, id).await?;
    if !blockers.is_empty() {
        return Err(Error::Conflict(format!(
            "task #{id} is blocked by {}",
            numbers(&blockers)
        )));
    }
    tx.execute(
        "UPDATE machine_tasks SET claimed_by = $2, claimed_at = clock_timestamp() WHERE id = $1",
        &[&id, &thread],
    )
    .await?;
    event(
        tx,
        id,
        "claimed",
        Some(thread),
        None,
        json!({"took_over": task.claimed_by}),
    )
    .await
}

/// Close a task as done or dropped, with a note on how it was verified (or
/// why it was dropped). A task a working thread holds can only be closed by
/// that thread: a person releases it, or cancels the thread, first.
pub async fn close(
    tx: &impl GenericClient,
    scope: Scope,
    by: Actor,
    id: i64,
    outcome: &str,
    note: &str,
) -> Result<()> {
    if !matches!(outcome, "done" | "dropped") {
        return Err(Error::Invalid("outcome is `done` or `dropped`".into()));
    }
    let note = note.trim();
    if note.is_empty() || note.chars().count() > 2000 {
        return Err(Error::Invalid(
            "say in 1 to 2,000 characters what verified it, or why it was dropped".into(),
        ));
    }
    let task = locked(tx, scope, id).await?;
    if fleet_managed(tx, id).await? {
        return Err(Error::Conflict(
            "fleet task closes only after verified publication".into(),
        ));
    }
    if task.status != "open" {
        return Err(Error::Conflict(format!(
            "task #{id} is already {}",
            task.status
        )));
    }
    if task.claimed_by != by.thread()
        && let Some(holder) = live_holder(tx, &task).await?
    {
        return Err(Error::Conflict(format!(
            "task #{id} is claimed by thread {holder}, which is still working on it"
        )));
    }
    tx.execute(
        "UPDATE machine_tasks SET status = $2, note = $3, closed_at = clock_timestamp(),
                closed_by_thread = $4, closed_by_user = $5
          WHERE id = $1",
        &[&id, &outcome, &note, &by.thread(), &by.person()],
    )
    .await?;
    event(
        tx,
        id,
        "closed",
        by.thread(),
        by.person(),
        json!({"outcome": outcome}),
    )
    .await
}

/// A person lets go of a thread's claim.
pub async fn release(tx: &impl GenericClient, scope: Scope, id: i64, by: Uuid) -> Result<()> {
    let task = locked(tx, scope, id).await?;
    let Some(holder) = task.claimed_by.filter(|_| task.status == "open") else {
        return Err(Error::Conflict(format!("task #{id} is not claimed")));
    };
    tx.execute(
        "UPDATE machine_tasks SET claimed_by = NULL, claimed_at = NULL WHERE id = $1",
        &[&id],
    )
    .await?;
    event(tx, id, "released", None, Some(by), json!({"from": holder})).await
}

/// One task with its links and history.
pub async fn show(client: &impl GenericClient, scope: Scope, id: i64) -> Result<Value> {
    let row = client
        .query_opt(
            &format!("{TASK_SELECT} WHERE t.machine_id = $1 AND t.id = $2"),
            &[&scope.machine, &id],
        )
        .await?
        .ok_or_else(|| Error::NotFound(format!("no task #{id} on this machine")))?;
    let mut task = task_json(&row);
    task["blocked_by"] = json!(
        client
            .query(
                "SELECT b.id, b.status FROM task_links l JOIN machine_tasks b ON b.id = l.blocked_by
                  WHERE l.task_id = $1 ORDER BY b.id",
                &[&id],
            )
            .await?
            .iter()
            .map(|r| json!({"id": r.get::<_, i64>(0), "status": r.get::<_, String>(1)}))
            .collect::<Vec<_>>()
    );
    task["events"] = json!(
        client
            .query(
                "SELECT e.kind, extract(epoch FROM e.at)::bigint, e.thread_id, e.actor_user, e.detail,
                        coalesce(u.display_name, u.email)
                   FROM task_events e LEFT JOIN users u ON u.id = e.actor_user
                  WHERE e.task_id = $1 ORDER BY e.id",
                &[&id],
            )
            .await?
            .iter()
            .map(|r| {
                json!({
                    "kind": r.get::<_, String>(0),
                    "at_unix": r.get::<_, i64>(1),
                    "thread": r.get::<_, Option<Uuid>>(2),
                    "user": r.get::<_, Option<Uuid>>(3),
                    // A person's name, for the history a team reads.
                    "user_name": r.get::<_, Option<String>>(5),
                    "detail": r.get::<_, Value>(4),
                })
            })
            .collect::<Vec<_>>()
    );
    let counts = unblocks(&open_links(client, &[scope.machine]).await?);
    set_unblocks(std::slice::from_mut(&mut task), &counts);
    Ok(task)
}

/// The machine's tasks, for people: open ones, or all.
pub async fn list(client: &impl GenericClient, scope: Scope, all: bool) -> Result<Vec<Value>> {
    let mut tasks: Vec<Value> = client
        .query(
            &format!(
                "{TASK_SELECT} WHERE t.machine_id = $1 AND ($2 OR t.status = 'open') ORDER BY t.id"
            ),
            &[&scope.machine, &all],
        )
        .await?
        .iter()
        .map(task_json)
        .collect();
    let counts = unblocks(&open_links(client, &[scope.machine]).await?);
    set_unblocks(&mut tasks, &counts);
    Ok(tasks)
}

/// The board states a team's list can be filtered by (TS-D6).
pub const STATES: [&str; 5] = ["ready", "claimed", "stale", "blocked", "closed"];

/// The tasks of several machines, for a team's page (TS-D6): the open ones
/// and those closed in the last 7 days, optionally of one state, at most
/// `cap` of them. Also says whether more matched.
pub async fn across(
    client: &impl GenericClient,
    machines: &[Uuid],
    state: Option<&str>,
    cap: usize,
) -> Result<(Vec<Value>, bool)> {
    if let Some(state) = state
        && !STATES.contains(&state)
    {
        return Err(Error::Invalid(format!(
            "a task state is one of {}",
            STATES.join(", ")
        )));
    }
    let mut tasks: Vec<Value> = client
        .query(
            &format!(
                "{TASK_SELECT} WHERE t.machine_id = ANY($1)
                   AND (t.status = 'open' OR t.closed_at > clock_timestamp() - interval '7 days')
                 ORDER BY t.status <> 'open', t.id"
            ),
            &[&machines],
        )
        .await?
        .iter()
        .map(task_json)
        .filter(|t| match state {
            None => true,
            Some("closed") => t["status"] != "open",
            Some(state) => t["state"] == state,
        })
        .collect();
    let more = tasks.len() > cap;
    tasks.truncate(cap);
    let counts = unblocks(&open_links(client, machines).await?);
    set_unblocks(&mut tasks, &counts);
    Ok((tasks, more))
}

/// How many open tasks wait on each task, directly or through other open
/// tasks (TS-D4). `edges` are `(task, blocked_by)` for open tasks only, so a
/// chain ends where a task is closed.
pub fn unblocks(edges: &[(i64, i64)]) -> HashMap<i64, usize> {
    let mut waiting: HashMap<i64, Vec<i64>> = HashMap::new();
    for &(task, blocker) in edges {
        waiting.entry(blocker).or_default().push(task);
    }
    waiting
        .keys()
        .map(|&blocker| {
            let mut seen = HashSet::new();
            let mut next = vec![blocker];
            while let Some(task) = next.pop() {
                for &waiter in waiting.get(&task).into_iter().flatten() {
                    if seen.insert(waiter) {
                        next.push(waiter);
                    }
                }
            }
            (blocker, seen.len())
        })
        .collect()
}

/// The links whose waiting task is open, on these machines.
async fn open_links(client: &impl GenericClient, machines: &[Uuid]) -> Result<Vec<(i64, i64)>> {
    Ok(client
        .query(
            "SELECT l.task_id, l.blocked_by FROM task_links l JOIN machine_tasks t ON t.id = l.task_id
              WHERE t.machine_id = ANY($1) AND t.status = 'open'",
            &[&machines],
        )
        .await?
        .iter()
        .map(|r| (r.get(0), r.get(1)))
        .collect())
}

/// A closed task unblocks nothing any more.
fn set_unblocks(tasks: &mut [Value], counts: &HashMap<i64, usize>) {
    for task in tasks {
        let open = task["status"] == "open";
        let id = task["id"].as_i64().unwrap_or_default();
        task["unblocks"] = json!(if open {
            counts.get(&id).copied().unwrap_or(0)
        } else {
            0
        });
    }
}

/// The first message of a thread a person starts on a task (TS-D2), and the
/// task's title: the task, what its finished blockers' notes say, and how to
/// close it. Refuses a task that is not ready now. The claim taken in the
/// thread's own transaction is the check that holds.
pub async fn brief(client: &impl GenericClient, scope: Scope, id: i64) -> Result<(String, String)> {
    let row = client
        .query_opt(
            "SELECT title, detail, status, claimed_by FROM machine_tasks
              WHERE id = $1 AND machine_id = $2",
            &[&id, &scope.machine],
        )
        .await?
        .ok_or_else(|| Error::NotFound(format!("no task #{id} on this machine")))?;
    let (title, detail): (String, String) = (row.get(0), row.get(1));
    let task = Locked {
        status: row.get(2),
        claimed_by: row.get(3),
    };
    if task.status != "open" {
        return Err(Error::Conflict(format!("task #{id} is {}", task.status)));
    }
    if let Some(holder) = live_holder(client, &task).await? {
        return Err(Error::Conflict(format!(
            "task #{id} is claimed by thread {holder}, which is still working on it"
        )));
    }
    let blockers = open_blockers(client, id).await?;
    if !blockers.is_empty() {
        return Err(Error::Conflict(format!(
            "task #{id} is blocked by {}",
            numbers(&blockers)
        )));
    }
    let mut message = format!("Work on task #{id}: {title}\n");
    if !detail.is_empty() {
        message.push_str(&format!("\n{detail}\n"));
    }
    let done = client
        .query(
            "SELECT b.id, b.title, b.status, b.note FROM task_links l
               JOIN machine_tasks b ON b.id = l.blocked_by
              WHERE l.task_id = $1 ORDER BY b.id",
            &[&id],
        )
        .await?;
    if !done.is_empty() {
        message.push_str("\nIt waited on:\n");
        for b in &done {
            message.push_str(&format!(
                "- #{} {} ({}): {}\n",
                b.get::<_, i64>(0),
                b.get::<_, String>(1),
                b.get::<_, String>(2),
                b.get::<_, Option<String>>(3).unwrap_or_default(),
            ));
        }
    }
    message.push_str(
        "\nThis thread holds the task's claim. When the work is done, close it with \
         task_close as done, saying what verified it. If it cannot be done, close it as \
         dropped and say why.",
    );
    Ok((title, message))
}

const TASK_SELECT: &str =
    "SELECT t.id, t.title, t.detail, t.parent_id, t.status, t.claimed_by, c.state,
        t.note, extract(epoch FROM t.created_at)::bigint, extract(epoch FROM t.closed_at)::bigint,
        (SELECT coalesce(array_agg(l.blocked_by ORDER BY l.blocked_by), '{}')
           FROM task_links l JOIN machine_tasks b ON b.id = l.blocked_by
          WHERE l.task_id = t.id AND b.status = 'open'),
        t.machine_id,
        (SELECT jsonb_build_object('run',f.run_id,'coordinator',r.coordinator,'state',f.state,'attempt',f.active_attempt) FROM fleet_items f JOIN fleet_runs r ON r.id=f.run_id WHERE f.task_id=t.id AND f.state NOT IN ('cancelled','failed') ORDER BY f.created_at DESC LIMIT 1)
   FROM machine_tasks t LEFT JOIN threads c ON c.id = t.claimed_by";

fn task_json(r: &tokio_postgres::Row) -> Value {
    let claimant_state: Option<String> = r.get(6);
    let open_blockers: Vec<i64> = r.get(10);
    let status: String = r.get(4);
    let claimed_by: Option<Uuid> = r.get(5);
    let fleet: Option<Value> = r.get(12);
    let managed = fleet.as_ref().is_some_and(|f| f["state"] != "integrated");
    let stale = fleet.as_ref().is_some_and(|f| f["state"] == "uncertain")
        || claimant_state
            .as_deref()
            .is_some_and(|s| !LIVE.contains(&s));
    json!({
        "id": r.get::<_, i64>(0),
        "machine_id": r.get::<_, Uuid>(11),
        "title": r.get::<_, String>(1),
        "detail": r.get::<_, String>(2),
        "parent": r.get::<_, Option<i64>>(3),
        "claimed_by": claimed_by,
        "claim_stale": stale,
        "ready": status == "open" && open_blockers.is_empty() && !managed
            && !claimant_state.as_deref().is_some_and(|s| LIVE.contains(&s)),
        "fleet": fleet,
        "state": state(&status, managed || claimed_by.is_some(), stale, !open_blockers.is_empty()),
        "status": status,
        "open_blockers": open_blockers,
        "note": r.get::<_, Option<String>>(7),
        "created_at_unix": r.get::<_, i64>(8),
        "closed_at_unix": r.get::<_, Option<i64>>(9),
    })
}

/// Where a task stands, as a board groups it (TS-D5): `done` or `dropped`
/// once closed; otherwise `claimed` while a working thread holds it, `stale`
/// once that thread has stopped, `blocked` while a blocker is open, and
/// `ready`.
fn state(status: &str, claimed: bool, stale: bool, blocked: bool) -> String {
    let state = match (status, claimed, stale, blocked) {
        ("open", true, false, _) => "claimed",
        ("open", true, true, _) => "stale",
        ("open", false, _, true) => "blocked",
        ("open", false, _, false) => "ready",
        (closed, ..) => closed,
    };
    state.to_owned()
}

struct Locked {
    status: String,
    claimed_by: Option<Uuid>,
}

async fn locked(tx: &impl GenericClient, scope: Scope, id: i64) -> Result<Locked> {
    let row = tx
        .query_opt(
            "SELECT status, claimed_by FROM machine_tasks WHERE id = $1 AND machine_id = $2 FOR UPDATE",
            &[&id, &scope.machine],
        )
        .await?
        .ok_or_else(|| Error::NotFound(format!("no task #{id} on this machine")))?;
    Ok(Locked {
        status: row.get(0),
        claimed_by: row.get(1),
    })
}

/// The task exists on this machine (blockers and parents may be closed).
async fn open_or_closed(client: &impl GenericClient, scope: Scope, id: i64) -> Result<()> {
    client
        .query_opt(
            "SELECT 1 FROM machine_tasks WHERE id = $1 AND machine_id = $2",
            &[&id, &scope.machine],
        )
        .await?
        .map(|_| ())
        .ok_or_else(|| Error::NotFound(format!("no task #{id} on this machine")))
}

async fn live_holder(client: &impl GenericClient, task: &Locked) -> Result<Option<Uuid>> {
    let Some(holder) = task.claimed_by else {
        return Ok(None);
    };
    let state: Option<String> = client
        .query_opt("SELECT state FROM threads WHERE id = $1", &[&holder])
        .await?
        .map(|r| r.get(0));
    Ok(state.filter(|s| LIVE.contains(&s.as_str())).map(|_| holder))
}

async fn open_blockers(client: &impl GenericClient, id: i64) -> Result<Vec<i64>> {
    Ok(client
        .query(
            "SELECT b.id FROM task_links l JOIN machine_tasks b ON b.id = l.blocked_by
              WHERE l.task_id = $1 AND b.status = 'open' ORDER BY b.id",
            &[&id],
        )
        .await?
        .iter()
        .map(|r| r.get(0))
        .collect())
}

async fn event(
    client: &impl GenericClient,
    task: i64,
    kind: &str,
    thread: Option<Uuid>,
    user: Option<Uuid>,
    detail: Value,
) -> Result<()> {
    client
        .execute(
            "INSERT INTO task_events (task_id, kind, thread_id, actor_user, detail) VALUES ($1, $2, $3, $4, $5)",
            &[&task, &kind, &thread, &user, &detail],
        )
        .await?;
    Ok(())
}

fn numbers(ids: &[i64]) -> String {
    ids.iter()
        .map(|id| format!("#{id}"))
        .collect::<Vec<_>>()
        .join(", ")
}

/// How the agent sees ready tasks.
pub fn describe_ready(tasks: &[Value]) -> String {
    if tasks.is_empty() {
        return "No task is ready.".into();
    }
    tasks
        .iter()
        .map(|t| {
            let mut line = format!("#{} {}", t["id"], t["title"].as_str().unwrap_or(""));
            if let Some(parent) = t["parent"].as_i64() {
                line.push_str(&format!(" (part of #{parent})"));
            }
            if t["mine"] == true {
                line.push_str(" (claimed by you)");
            }
            line
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// How the agent sees one task.
pub fn describe(task: &Value) -> String {
    let mut out = format!(
        "#{} [{}] {}\n",
        task["id"],
        task["status"].as_str().unwrap_or(""),
        task["title"].as_str().unwrap_or("")
    );
    if let Some(detail) = task["detail"].as_str().filter(|d| !d.is_empty()) {
        out.push_str(&format!("{detail}\n"));
    }
    if let Some(parent) = task["parent"].as_i64() {
        out.push_str(&format!("part of #{parent}\n"));
    }
    let blockers: Vec<String> = task["blocked_by"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|b| format!("#{} ({})", b["id"], b["status"].as_str().unwrap_or("")))
        .collect();
    if !blockers.is_empty() {
        out.push_str(&format!("blocked by: {}\n", blockers.join(", ")));
    }
    if let Some(holder) = task["claimed_by"].as_str() {
        let stale = if task["claim_stale"] == true {
            ", stale"
        } else {
            ""
        };
        out.push_str(&format!("claimed by thread {holder}{stale}\n"));
    }
    if let Some(note) = task["note"].as_str() {
        out.push_str(&format!("note: {note}\n"));
    }
    out
}

async fn fleet_managed(client: &impl GenericClient, id: i64) -> Result<bool> {
    Ok(client.query_one("SELECT EXISTS(SELECT 1 FROM fleet_items WHERE task_id=$1 AND state NOT IN ('cancelled','failed','integrated'))", &[&id]).await?.get(0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_task_unblocks_what_waits_on_it_through_chains() {
        // #2 and #4 wait on #1, and #3 waits on #2.
        let counts = unblocks(&[(2, 1), (3, 2), (4, 1)]);
        assert_eq!(counts.get(&1), Some(&3), "#2, #3 and #4 wait on #1");
        assert_eq!(counts.get(&2), Some(&1));
        assert_eq!(counts.get(&3), None, "nothing waits on #3");
        // A task reached two ways counts once.
        let diamond = unblocks(&[(2, 1), (3, 1), (4, 2), (4, 3)]);
        assert_eq!(diamond.get(&1), Some(&3));
    }

    #[test]
    fn a_board_state_comes_from_status_claim_and_blockers() {
        assert_eq!(state("open", false, false, false), "ready");
        assert_eq!(state("open", false, false, true), "blocked");
        assert_eq!(state("open", true, false, false), "claimed");
        assert_eq!(state("open", true, true, false), "stale");
        assert_eq!(state("done", true, false, false), "done");
        assert_eq!(state("dropped", false, false, true), "dropped");
    }
}

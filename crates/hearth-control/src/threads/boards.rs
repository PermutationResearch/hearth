//! Boards (docs/plans/boards-and-goal-waves.md, phase 1): a small board on a
//! machine that people and, later, a goal run's threads post to.
//!
//! - **One lock.** A post locks its board's row, takes the next number and
//!   the chain head from it, and moves both on, in the post's transaction
//!   (migration 67's `board_posts_chain`). The same row holds the board's
//!   token budget, so a reservation (phase 2) commits with its post.
//! - **At most 100 posts** of at most 2,048 characters. A full board refuses
//!   a post; a person starts a new board.
//! - **An append-only chain.** Each post links the one before, over its
//!   text's digest, so a recorded redaction keeps every link;
//!   `integrity::verify` recomputes the chains.

use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;

use super::{Threads, check_workdir, hex};
use crate::audit::{self, Event, Outcome};
use crate::authz::Action;
use crate::db::GenericClient;
use crate::hostrpc::HostRpc;
use crate::principal::Principal;
use crate::service::Control;
use crate::{Error, Result};

/// The most posts a board holds; migration 67 holds the same.
pub const MAX_POSTS: i64 = 100;
/// The longest post, in characters; migration 67 holds the same.
pub const MAX_POST_CHARS: usize = 2048;
const MAX_NAME_CHARS: usize = 100;

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NewBoard {
    pub name: String,
    pub token_budget: i64,
    #[serde(default)]
    pub workdir: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NewPost {
    pub text: String,
}

fn check_name(name: &str) -> Result<()> {
    let n = name.chars().count();
    if n == 0 || n > MAX_NAME_CHARS || name.trim().is_empty() || name.chars().any(char::is_control)
    {
        return Err(Error::Invalid(
            "a board's name is 1 to 100 characters, on one line".into(),
        ));
    }
    Ok(())
}

fn check_text(text: &str) -> Result<()> {
    if text.trim().is_empty() || text.chars().count() > MAX_POST_CHARS {
        return Err(Error::Invalid(format!(
            "a post is 1 to {MAX_POST_CHARS} characters"
        )));
    }
    Ok(())
}

/// Who writes a post.
#[derive(Clone, Copy, Debug)]
pub(super) enum Author {
    Person(Uuid),
    /// A goal run's thread, through its board tools.
    Thread(Uuid),
    /// The control plane: a wave's report.
    System,
}

/// Add a post under the board's lock and return its number, or refuse it
/// when the board is full. The chain trigger takes the same row lock again
/// and moves the head; holding it here first keeps the refusal and the post
/// in one decision, and lets a caller reserve from the board's budget in
/// the same transaction.
pub(super) async fn post(
    tx: &impl GenericClient,
    board: Uuid,
    author: Author,
    kind: &str,
    text: &str,
    checks: Option<&Value>,
) -> Result<i64> {
    check_text(text)?;
    let seq: i64 = tx
        .query_opt("SELECT seq FROM boards WHERE id = $1 FOR UPDATE", &[&board])
        .await?
        .ok_or_else(|| Error::NotFound(format!("no board {board}")))?
        .get(0);
    if seq >= MAX_POSTS {
        return Err(Error::Conflict(format!(
            "the board is full: it holds {MAX_POSTS} posts. Start a new board"
        )));
    }
    let (kind_of, user, thread) = match author {
        Author::Person(id) => ("user", Some(id), None),
        Author::Thread(id) => ("thread", None, Some(id)),
        Author::System => ("system", None, None),
    };
    // Number, time, digest and links come from the chain trigger.
    Ok(tx
        .query_one(
            "INSERT INTO board_posts (board_id, seq, author_kind, author_user, author_thread, kind,
                                      text, checks, text_sha256, prev_hash, hash)
             VALUES ($1, 0, $2, $3, $4, $5, $6, $7, '', '', '')
             RETURNING seq",
            &[&board, &kind_of, &user, &thread, &kind, &text, &checks],
        )
        .await?
        .get(0))
}

/// Create a board in `tx`, audited as `board.create`: what a person's new
/// board and a new goal run (phase 2) both do.
pub(super) async fn insert(
    tx: &impl GenericClient,
    who: &Principal,
    team: Uuid,
    machine: Uuid,
    user: Uuid,
    new: &NewBoard,
) -> Result<Uuid> {
    check_name(&new.name)?;
    if new.token_budget <= 0 {
        return Err(Error::Invalid("token_budget must be positive".into()));
    }
    let workdir = new.workdir.clone().unwrap_or_else(|| "~".into());
    check_workdir(&workdir)?;
    let id = Uuid::new_v4();
    tx.execute(
        "INSERT INTO boards (id, team_id, machine_id, created_by, name, workdir, tokens_budget)
         VALUES ($1, $2, $3, $4, $5, $6, $7)",
        &[
            &id,
            &team,
            &machine,
            &user,
            &new.name,
            &workdir,
            &new.token_budget,
        ],
    )
    .await?;
    audit::record(
        tx,
        Event {
            actor: who,
            action: "board.create",
            outcome: Outcome::Ok,
            team: Some(team),
            machine: Some(machine),
            host: None,
            detail: json!({"board": id, "token_budget": new.token_budget}),
        },
    )
    .await?;
    Ok(id)
}

/// A board's posts after number `after`, oldest first.
pub(super) async fn posts(
    client: &impl GenericClient,
    board: Uuid,
    after: i64,
) -> Result<Vec<Value>> {
    Ok(client
        .query(
            "SELECT p.seq, extract(epoch FROM p.at)::bigint, p.author_kind,
                    coalesce(u.display_name, u.email), p.author_thread, p.kind, p.text, p.checks
               FROM board_posts p LEFT JOIN users u ON u.id = p.author_user
              WHERE p.board_id = $1 AND p.seq > $2 ORDER BY p.seq",
            &[&board, &after],
        )
        .await?
        .iter()
        .map(|r| {
            json!({
                "seq": r.get::<_, i64>(0),
                "at_unix": r.get::<_, i64>(1),
                "author": {
                    "kind": r.get::<_, String>(2),
                    "user": r.get::<_, Option<String>>(3),
                    "thread": r.get::<_, Option<Uuid>>(4),
                },
                "kind": r.get::<_, String>(5),
                "text": r.get::<_, String>(6),
                "checks": r.get::<_, Option<Value>>(7),
            })
        })
        .collect())
}

impl Threads {
    /// Create a board on a machine, for those who may start threads there.
    pub async fn create_board<R: HostRpc>(
        &self,
        control: &Control<R>,
        who: &Principal,
        team: &str,
        machine: &str,
        new: NewBoard,
    ) -> Result<Value> {
        let user = who
            .user_id()
            .ok_or_else(|| Error::Denied("only people create boards".into()))?;
        let (machine, _, _) = control
            .machine_for(who, team, machine, Action::CreateThread)
            .await?;
        let mut client = self.inner.pool.get().await?;
        let tx = client.transaction().await?;
        let id = insert(&tx, who, machine.team_id, machine.id, user, &new).await?;
        tx.commit().await?;
        drop(client);
        self.board_json(id, false).await
    }

    /// The machine's boards, newest first, without their posts.
    pub async fn boards<R: HostRpc>(
        &self,
        control: &Control<R>,
        who: &Principal,
        team: &str,
        machine: &str,
    ) -> Result<Vec<Value>> {
        let (machine, _, _) = control
            .machine_for(who, team, machine, Action::ViewThread)
            .await?;
        let client = self.inner.pool.get().await?;
        let ids: Vec<Uuid> = client
            .query(
                "SELECT id FROM boards WHERE machine_id = $1 ORDER BY created_at DESC LIMIT 100",
                &[&machine.id],
            )
            .await?
            .iter()
            .map(|r| r.get(0))
            .collect();
        drop(client);
        let mut boards = Vec::new();
        for id in ids {
            boards.push(self.board_json(id, false).await?);
        }
        Ok(boards)
    }

    /// One board with its posts, for those who may view the machine's threads.
    pub async fn board<R: HostRpc>(
        &self,
        control: &Control<R>,
        who: &Principal,
        team: &str,
        machine: &str,
        id: Uuid,
    ) -> Result<Value> {
        self.board_on(control, who, team, machine, id, Action::ViewThread)
            .await?;
        self.board_json(id, true).await
    }

    /// A person's note on a board. Returns the board with its posts.
    pub async fn post_to_board<R: HostRpc>(
        &self,
        control: &Control<R>,
        who: &Principal,
        team: &str,
        machine: &str,
        id: Uuid,
        new: NewPost,
    ) -> Result<Value> {
        let user = who
            .user_id()
            .ok_or_else(|| Error::Denied("only people post notes".into()))?;
        let (team_id, machine_id) = self
            .board_on(control, who, team, machine, id, Action::CreateThread)
            .await?;
        let mut client = self.inner.pool.get().await?;
        let tx = client.transaction().await?;
        let seq = post(&tx, id, Author::Person(user), "note", &new.text, None).await?;
        audit::record(
            &tx,
            Event {
                actor: who,
                action: "board.post",
                outcome: Outcome::Ok,
                team: Some(team_id),
                machine: Some(machine_id),
                host: None,
                detail: json!({"board": id, "seq": seq}),
            },
        )
        .await?;
        tx.commit().await?;
        drop(client);
        self.board_json(id, true).await
    }

    /// The board, when it is on this machine and `who` may act there: its
    /// team and machine.
    async fn board_on<R: HostRpc>(
        &self,
        control: &Control<R>,
        who: &Principal,
        team: &str,
        machine: &str,
        id: Uuid,
        action: Action,
    ) -> Result<(Uuid, Uuid)> {
        let (machine, _, _) = control.machine_for(who, team, machine, action).await?;
        let client = self.inner.pool.get().await?;
        client
            .query_opt(
                "SELECT 1 FROM boards WHERE id = $1 AND machine_id = $2",
                &[&id, &machine.id],
            )
            .await?
            .map(|_| (machine.team_id, machine.id))
            .ok_or_else(|| Error::NotFound(format!("no board {id} on this machine")))
    }

    pub(super) async fn board_json(&self, id: Uuid, with_posts: bool) -> Result<Value> {
        let client = self.inner.pool.get().await?;
        let row = client
            .query_one(
                "SELECT b.id, b.name, b.workdir, b.tokens_budget, b.tokens_reserved, b.seq, b.head,
                        extract(epoch FROM b.created_at)::bigint,
                        coalesce(u.display_name, u.email), b.created_by
                   FROM boards b JOIN users u ON u.id = b.created_by WHERE b.id = $1",
                &[&id],
            )
            .await?;
        let mut board = json!({
            "id": row.get::<_, Uuid>(0),
            "name": row.get::<_, String>(1),
            "workdir": row.get::<_, String>(2),
            "tokens_budget": row.get::<_, i64>(3),
            "tokens_reserved": row.get::<_, i64>(4),
            "posts_count": row.get::<_, i64>(5),
            "max_posts": MAX_POSTS,
            "head": hex(&row.get::<_, Vec<u8>>(6)),
            "created_at_unix": row.get::<_, i64>(7),
            "created_by": row.get::<_, Option<String>>(8),
            "created_by_id": row.get::<_, Uuid>(9),
        });
        if with_posts {
            let posts = posts(&*client, id, 0).await?;
            board["posts"] = json!(posts);
        }
        Ok(board)
    }
}

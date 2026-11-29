//! Subagents (T-D7) and the task graph tools (T-D11), as the runner runs
//! them. A subagent is a full thread on the same machine, started by a tool
//! call: it acts as the same person, inherits the parent's mode and model,
//! spends from the parent's budget, and may work in a git worktree of its
//! own. Nothing here schedules agents on its own: the model decides.
//! A child started with `wake` wakes its parent once it and its waking
//! siblings have ended their turns ([`super::agent_wakeup`]).

use std::time::Instant;

use super::*;
use crate::sshexec::quote;
use crate::tasks::{self, Actor, NewTask, Scope};

/// How deep subagents nest: a thread, its subagents, theirs.
pub(super) const MAX_DEPTH: i32 = 2;
/// Subagents of one thread running at once.
const MAX_RUNNING: i64 = 4;
/// Subagents one task may start in all, across its tree (the thread a person
/// started, its subagents and theirs), by default. Depth and running caps
/// bound a team at any moment; this bounds one that keeps starting new
/// subagents one after another, which a thread without a token budget
/// otherwise could.
pub(super) const DEFAULT_MAX_SPAWNS: i64 = 32;
const MAX_WAIT: Duration = Duration::from_secs(600);
const WORKTREE_TIMEOUT: Duration = Duration::from_secs(120);

/// Makes (or reuses) the subagent's worktree; prints its working directory,
/// the repository, the worktree's root and the commit it starts from. `WD`,
/// `KEY` and `ROOT` are set before it.
const WORKTREE: &str = r#"
top=$(git -C "$WD" rev-parse --show-toplevel 2>/dev/null) || { echo "$WD is not inside a git checkout" >&2; exit 3; }
rel=$(git -C "$WD" rev-parse --show-prefix)
dir="$ROOT/$KEY"
branch="hearth/agent-$KEY"
case "$dir/" in "$top"/*) echo "$dir would be inside the checkout $top" >&2; exit 4;; esac
if [ -e "$dir" ]; then
  have=$(git -C "$dir" rev-parse --abbrev-ref HEAD 2>/dev/null || true)
  if [ "$have" != "$branch" ]; then echo "$dir is on $have, not $branch" >&2; exit 5; fi
else
  mkdir -p "$ROOT"
  git -C "$top" worktree add -q -b "$branch" "$dir" HEAD >&2
fi
# The parent's directory may hold nothing git tracks yet.
mkdir -p "$dir/$rel"
printf 'hearth-worktree=%s\n' "$dir/${rel%/}"
printf 'hearth-worktree-repo=%s\n' "$top"
printf 'hearth-worktree-root=%s\n' "$dir"
printf 'hearth-worktree-base=%s\n' "$(git -C "$dir" merge-base HEAD "$(git -C "$top" rev-parse HEAD)")"
"#;

/// Why a spawn's thread was not created: the parent already started a child
/// for this `request_id`.
const DUPLICATE_REQUEST: &str = "a subagent was already started for this request_id";

/// What the parent asked of a spawn besides the task (docs/plans/thread-orchestration.md).
#[derive(Clone, Debug)]
pub(crate) struct Spawn {
    /// The parent's name for this request: a second spawn with it finds the
    /// first child instead of starting another.
    pub request_id: Option<String>,
    /// Wake the parent with this child's report when its turn ends.
    pub wake: bool,
}

impl Spawn {
    fn from_args(args: &Value) -> std::result::Result<Self, String> {
        let wake = args["wake"] == true;
        if wake && args["wait"] == true {
            return Err("use wait or wake, not both".into());
        }
        let request_id = match args.get("request_id") {
            None | Some(Value::Null) => None,
            Some(Value::String(id))
                if !id.trim().is_empty() && id.chars().count() <= 200 && !id.contains('\0') =>
            {
                Some(id.clone())
            }
            Some(_) => return Err("request_id is a string of 1 to 200 characters".into()),
        };
        Ok(Self { request_id, wake })
    }
}

/// Record a child in its creating transaction. A `request_id` the parent
/// already used refuses the child, and with it the whole transaction.
pub(super) async fn record_spawn(
    tx: &impl GenericClient,
    parent: Uuid,
    child: Uuid,
    spawn: &Spawn,
) -> Result<()> {
    let recorded = tx
        .execute(
            "INSERT INTO subagent_spawns (child_thread_id, parent_thread_id, request_id, wake)
             VALUES ($1, $2, $3, $4) ON CONFLICT (parent_thread_id, request_id) DO NOTHING",
            &[&child, &parent, &spawn.request_id, &spawn.wake],
        )
        .await?;
    if recorded == 0 {
        return Err(Error::Conflict(DUPLICATE_REQUEST.into()));
    }
    Ok(())
}

/// A worktree made for a subagent.
pub(super) struct Worktree {
    /// The child's working directory inside it.
    pub(super) workdir: String,
    pub(super) repo: String,
    pub(super) root: String,
    pub(super) branch: String,
    pub(super) base: String,
}

impl Threads {
    pub(super) async fn task_tool(
        &self,
        thread: &Thread,
        tool: &str,
        args: &Value,
    ) -> Result<Outcome> {
        let scope = Scope {
            machine: thread.machine_id,
            team: thread.team_id,
        };
        let id = || {
            args.get("id")
                .and_then(Value::as_i64)
                .ok_or_else(|| Error::Invalid("`id` is a task number".into()))
        };
        let mut client = self.inner.pool.get().await?;
        match tool {
            "task_add" => {
                let listed = args["blocked_by"].as_array().cloned().unwrap_or_default();
                let blocked: Vec<i64> = listed.iter().filter_map(Value::as_i64).collect();
                if blocked.len() != listed.len() {
                    return Err(Error::Invalid("blocked_by lists task numbers".into()));
                }
                let tx = client.transaction().await?;
                lock(&tx, thread.id).await?;
                let added = tasks::add(
                    &tx,
                    scope,
                    Actor::Thread(thread.id),
                    NewTask {
                        title: args["title"].as_str().unwrap_or(""),
                        detail: args["detail"].as_str().unwrap_or(""),
                        blocked_by: &blocked,
                        parent: args["parent"].as_i64(),
                    },
                )
                .await?;
                tx.commit().await?;
                Ok(Outcome::ok(format!("Added task #{added}.")))
            }
            "task_ready" => Ok(Outcome::ok(tasks::describe_ready(
                &tasks::ready(&*client, scope, thread.id).await?,
            ))),
            "task_claim" => {
                let id = id()?;
                let tx = client.transaction().await?;
                lock(&tx, thread.id).await?;
                tasks::claim(&tx, scope, thread.id, id).await?;
                tx.commit().await?;
                Ok(Outcome::ok(format!("You hold task #{id}.")))
            }
            "task_close" => {
                let id = id()?;
                let outcome = args["outcome"].as_str().unwrap_or("");
                let tx = client.transaction().await?;
                lock(&tx, thread.id).await?;
                tasks::close(
                    &tx,
                    scope,
                    Actor::Thread(thread.id),
                    id,
                    outcome,
                    args["note"].as_str().unwrap_or(""),
                )
                .await?;
                tx.commit().await?;
                Ok(Outcome::ok(format!("Closed task #{id} as {outcome}.")))
            }
            "task_show" => Ok(Outcome::ok(tasks::describe(
                &tasks::show(&*client, scope, id()?).await?,
            ))),
            other => Err(Error::Internal(format!("no task tool {other}"))),
        }
    }

    pub(super) async fn agent_tool(
        &self,
        thread: &Thread,
        tool: &str,
        args: &Value,
        cancelled: &mut watch::Receiver<Option<Principal>>,
    ) -> Result<Outcome> {
        match tool {
            "spawn_agent" => self.spawn_agent(thread, args, cancelled).await,
            "agent_result" => {
                let child = self.child(thread, args).await?;
                let wait = args["wait_secs"]
                    .as_u64()
                    .unwrap_or(0)
                    .min(MAX_WAIT.as_secs());
                self.wait_child(child.id, Duration::from_secs(wait), cancelled)
                    .await?;
                Ok(Outcome::ok(self.report(child.id).await?))
            }
            "steer_agent" => {
                let child = self.child(thread, args).await?;
                let message = args["message"].as_str().unwrap_or("");
                check_message(message)?;
                if matches!(child.state.as_str(), "running" | "waiting_approval") {
                    return Err(Error::Conflict(format!(
                        "subagent {} is still working; wait for it with agent_result first",
                        child.id
                    )));
                }
                self.start_run(child.id, &thread.starter(), message, None, None)
                    .await?;
                Ok(Outcome::ok(format!(
                    "Sent; subagent {} works on it now.",
                    child.id
                )))
            }
            "stop_agent" => {
                let child = self.child(thread, args).await?;
                let starter = thread.starter();
                let mut client = self.inner.pool.get().await?;
                let tx = client.transaction().await?;
                lock(&tx, child.id).await?;
                let row = tx
                    .query_one(
                        "SELECT state, lease_owner FROM threads WHERE id = $1",
                        &[&child.id],
                    )
                    .await?;
                let state: String = row.get(0);
                let owner: Option<String> = row.get(1);
                if !matches!(state.as_str(), "running" | "waiting_approval") {
                    return Err(Error::Conflict(format!(
                        "subagent {} is not working on anything",
                        child.id
                    )));
                }
                let event =
                    insert_event(&tx, child.id, &starter, "turn.cancel_requested", json!({}))
                        .await?;
                tx.commit().await?;
                if let Some(run) = self
                    .inner
                    .runs
                    .lock()
                    .unwrap()
                    .get(&child.id)
                    .filter(|run| Some(run.owner.as_str()) == owner.as_deref())
                {
                    let _ = run.cancel.send(Some(starter.clone()));
                }
                self.publish(child.id, Live::Event(event));
                drop(client);
                if state == "waiting_approval" {
                    match self.end_waiting(&child, &starter).await {
                        Ok(()) | Err(Error::Conflict(_)) => {}
                        Err(error) => return Err(error),
                    }
                    return Ok(Outcome::ok(format!("Stopped subagent {}.", child.id)));
                }
                Ok(Outcome::ok(format!("Stopping subagent {}.", child.id)))
            }
            "list_agents" => {
                let client = self.inner.pool.get().await?;
                let rows = client
                    .query(
                        "SELECT id, title, state, tokens_used FROM threads
                          WHERE parent_thread_id = $1 ORDER BY created_at",
                        &[&thread.id],
                    )
                    .await?;
                if rows.is_empty() {
                    return Ok(Outcome::ok("You have no subagents."));
                }
                Ok(Outcome::ok(
                    rows.iter()
                        .map(|r| {
                            format!(
                                "{} [{}] {} ({} tokens)",
                                r.get::<_, Uuid>(0),
                                r.get::<_, String>(2),
                                r.get::<_, String>(1),
                                r.get::<_, i64>(3)
                            )
                        })
                        .collect::<Vec<_>>()
                        .join("\n"),
                ))
            }
            other => Err(Error::Internal(format!("no agent tool {other}"))),
        }
    }

    async fn spawn_agent(
        &self,
        parent: &Thread,
        args: &Value,
        cancelled: &mut watch::Receiver<Option<Principal>>,
    ) -> Result<Outcome> {
        if self.fleet_command(parent.id).await?.is_some() {
            return Ok(Outcome::error(
                "fleet workers cannot spawn nested agents; return follow-up work to the coordinator",
            ));
        }
        let task = args["task"].as_str().unwrap_or("").to_owned();
        check_message(&task)?;
        let spawn = match Spawn::from_args(args) {
            Ok(spawn) => spawn,
            Err(why) => return Ok(Outcome::error(why)),
        };
        // A repeated request (a call cut off by a restart, issued again)
        // makes no second child and no second worktree.
        if let Some(existing) = self.spawned(parent.id, spawn.request_id.as_deref()).await? {
            return self.already_spawned(existing).await;
        }
        if parent.depth + 1 > MAX_DEPTH {
            return Ok(Outcome::error(format!(
                "subagents nest at most {MAX_DEPTH} levels deep; do this part yourself"
            )));
        }
        let started: i64 = {
            let client = self.inner.pool.get().await?;
            client
                .query_one(
                    "WITH RECURSIVE up AS (
                         SELECT id, parent_thread_id FROM threads WHERE id = $1
                         UNION ALL
                         SELECT t.id, t.parent_thread_id FROM threads t JOIN up ON t.id = up.parent_thread_id),
                     tree AS (
                         SELECT id FROM threads
                          WHERE parent_thread_id = (SELECT id FROM up WHERE parent_thread_id IS NULL)
                         UNION ALL
                         SELECT t.id FROM threads t JOIN tree ON t.parent_thread_id = tree.id)
                     SELECT count(*) FROM tree",
                    &[&parent.id],
                )
                .await?
                .get(0)
        };
        let max_spawns = self.inner.max_spawns;
        if started >= max_spawns {
            return Ok(Outcome::error(format!(
                "this task has started {max_spawns} subagents already, the most one task may; finish the rest yourself"
            )));
        }
        let running: i64 = {
            let client = self.inner.pool.get().await?;
            client
                .query_one(
                    "SELECT count(*) FROM threads
                      WHERE parent_thread_id = $1 AND state IN ('running', 'waiting_approval')",
                    &[&parent.id],
                )
                .await?
                .get(0)
        };
        if running >= MAX_RUNNING {
            return Ok(Outcome::error(format!(
                "{MAX_RUNNING} subagents are already running; wait for one with agent_result"
            )));
        }
        let access = self.access()?;
        let (team, machine) = self.names(parent).await?;
        let starter = parent.starter();
        access
            .allowed(&starter, &team, &machine, Action::CreateThread)
            .await?;
        let id = Uuid::new_v4();
        let worktree = if args["worktree"] == true {
            match self.worktree(parent, id, cancelled).await? {
                Ok(tree) => Some(tree),
                Err(outcome) => return Ok(outcome),
            }
        } else {
            None
        };
        let workdir = worktree
            .as_ref()
            .map_or_else(|| parent.workdir.clone(), |t| t.workdir.clone());
        let title = args["title"]
            .as_str()
            .map(str::to_owned)
            .unwrap_or_else(|| title_from(&task))
            .trim()
            .to_owned();
        if title.is_empty() || title.chars().count() > 200 {
            return Err(Error::Invalid("a title has 1 to 200 characters".into()));
        }
        // The parent's mode now, not when it started.
        let mode = self.thread(parent.id).await?.mode;
        let owner = self
            .insert_thread(
                &starter,
                ThreadRow {
                    id,
                    team: parent.team_id,
                    machine: parent.machine_id,
                    started_by: parent.started_by,
                    title: title.clone(),
                    model: parent.model.clone(),
                    provider_binding: None,
                    token_budget: None,
                    mode,
                    workdir: workdir.clone(),
                    verify: None,
                    parent: Some(parent.id),
                    depth: parent.depth + 1,
                    origin: Origin {
                        spawn: Some(spawn.clone()),
                        ..Origin::default()
                    },
                },
                &task,
                None,
                json!({"thread": id, "parent": parent.id}),
            )
            .await;
        // Another instance won the same request between the check above and
        // this insert: report its child. The worktree made here stays unused.
        let owner = match owner {
            Err(Error::Conflict(why)) if why == DUPLICATE_REQUEST => {
                match self.spawned(parent.id, spawn.request_id.as_deref()).await? {
                    Some(existing) => return self.already_spawned(existing).await,
                    None => return Err(Error::Conflict(why)),
                }
            }
            other => other?,
        };
        if let Some(tree) = &worktree {
            let mut client = self.inner.pool.get().await?;
            let tx = client.transaction().await?;
            lock(&tx, parent.id).await?;
            tx
                .execute(
                    "INSERT INTO machine_worktrees (machine_id, team_id, thread_id, repo, path, branch, base)
                     VALUES ($1, $2, $3, $4, $5, $6, $7)",
                    &[
                        &parent.machine_id,
                        &parent.team_id,
                        &id,
                        &tree.repo,
                        &tree.root,
                        &tree.branch,
                        &tree.base,
                    ],
                )
                .await?;
            tx.commit().await?;
        }
        self.spawn_run(id, owner).await?;
        if args["wait"] == true {
            self.wait_child(id, MAX_WAIT, cancelled).await?;
            return Ok(Outcome::ok(format!(
                "Subagent {id} ({title}).\n{}",
                self.report(id).await?
            )));
        }
        if spawn.wake {
            return Ok(Outcome::ok(format!(
                "Started subagent {id} ({title}) in {workdir}. End your turn: once it and your other \
                 subagents started with wake have ended theirs, you are woken with their reports."
            )));
        }
        Ok(Outcome::ok(format!(
            "Started subagent {id} ({title}) in {workdir}. agent_result tells you how it does."
        )))
    }

    /// The child the parent already started for `request`, if any.
    async fn spawned(&self, parent: Uuid, request: Option<&str>) -> Result<Option<Uuid>> {
        let Some(request) = request else {
            return Ok(None);
        };
        let client = self.inner.pool.get().await?;
        Ok(client
            .query_opt(
                "SELECT child_thread_id FROM subagent_spawns
                  WHERE parent_thread_id = $1 AND request_id = $2",
                &[&parent, &request],
            )
            .await?
            .map(|row| row.get(0)))
    }

    async fn already_spawned(&self, child: Uuid) -> Result<Outcome> {
        let title = self.thread(child).await?.title;
        Ok(Outcome::ok(format!(
            "Subagent {child} ({title}) was already started for this request_id; no other was started.\n{}",
            self.report(child).await?
        )))
    }

    /// Create (or reuse) the child's worktree of the parent's repository.
    /// Returns its working directory, or what to tell the model.
    async fn worktree(
        &self,
        parent: &Thread,
        child: Uuid,
        cancelled: &mut watch::Receiver<Option<Principal>>,
    ) -> Result<std::result::Result<Worktree, Outcome>> {
        let key = hex(&Sha256::digest(child.to_string().as_bytes()))[..24].to_owned();
        let root = match &self.inner.worktree_root {
            Some(root) => quote(root),
            None => "\"$HOME/.hearth/worktrees\"".into(),
        };
        let script = format!(
            "set -eu\nWD={}\nKEY={}\nROOT={root}\n{WORKTREE}",
            quote(&parent.workdir),
            quote(&key)
        );
        let call = format!("worktree-{}", child.simple());
        let mut session = match self.reach(parent, &call, cancelled).await? {
            Reach::Ready(session) => session,
            Reach::Unreachable(outcome) => return Ok(Err(outcome)),
            Reach::AccessLost(why) => return Ok(Err(Outcome::error(why))),
        };
        let ran = session
            .key
            .run(
                &session.target,
                &script,
                None,
                WORKTREE_TIMEOUT,
                &mut session.flag,
            )
            .await;
        session.close().await;
        let output = match ran {
            Ok(output) if output.ssh_failed() => {
                return Ok(Err(tools::runner_failed(&String::from_utf8_lossy(
                    &output.stderr,
                ))));
            }
            Ok(output) => output,
            Err(err) => return Ok(Err(tools::runner_failed(&err.to_string()))),
        };
        let stdout = String::from_utf8_lossy(&output.stdout);
        let field = |name: &str| {
            stdout
                .lines()
                .find_map(|l| l.strip_prefix(&format!("hearth-worktree{name}=")))
                .map(|v| v.trim_end_matches('/').to_owned())
        };
        match (field(""), field("-repo"), field("-root"), field("-base")) {
            (Some(workdir), Some(repo), Some(root), Some(base)) if output.status == Some(0) => {
                Ok(Ok(Worktree {
                    workdir,
                    repo,
                    root,
                    branch: format!("hearth/agent-{key}"),
                    base,
                }))
            }
            _ => Ok(Err(Outcome::error(format!(
                "could not make a worktree: {}",
                tools::cut(String::from_utf8_lossy(&output.stderr).trim(), 1000)
            )))),
        }
    }

    /// The subagent `args["id"]` names (its thread id, or its title), if it
    /// is this thread's.
    async fn child(&self, thread: &Thread, args: &Value) -> Result<Thread> {
        let given = args["id"].as_str().unwrap_or("").trim();
        if given.is_empty() {
            return Err(Error::Invalid("`id` is a subagent's id or title".into()));
        }
        let id = match Uuid::parse_str(given) {
            Ok(id) => id,
            Err(_) => {
                let client = self.inner.pool.get().await?;
                let rows = client
                    .query(
                        "SELECT id FROM threads WHERE parent_thread_id = $1 AND title = $2",
                        &[&thread.id, &given],
                    )
                    .await?;
                match rows.as_slice() {
                    [one] => one.get(0),
                    [] => {
                        return Err(Error::NotFound(format!(
                            "no subagent of this thread is called {given:?}"
                        )));
                    }
                    _ => {
                        return Err(Error::Conflict(format!(
                            "several subagents are called {given:?}; use the id"
                        )));
                    }
                }
            }
        };
        match self.find(id).await? {
            Some(child) if child.parent_thread_id == Some(thread.id) => Ok(child),
            _ => Err(Error::NotFound(format!("no subagent {id} of this thread"))),
        }
    }

    /// Wait until the subagent's turn ends or needs a person, or `timeout`
    /// passes, or this run is cancelled.
    async fn wait_child(
        &self,
        id: Uuid,
        timeout: Duration,
        cancelled: &mut watch::Receiver<Option<Principal>>,
    ) -> Result<()> {
        let deadline = Instant::now() + timeout;
        loop {
            if self.thread(id).await?.state != "running" || Instant::now() >= deadline {
                return Ok(());
            }
            tokio::select! {
                _ = tokio::time::sleep(Duration::from_millis(200)) => {}
                _ = wait_cancelled(cancelled) => return Ok(()),
            }
        }
    }

    /// What the parent's model is told about a subagent.
    pub(super) async fn report(&self, id: Uuid) -> Result<String> {
        let client = self.inner.pool.get().await?;
        let child = self.thread_in(&*client, id).await?;
        self.report_in(&*client, &child).await
    }

    pub(super) async fn report_in(
        &self,
        client: &impl GenericClient,
        child: &Thread,
    ) -> Result<String> {
        let id = child.id;
        let tokens = format!("({} tokens so far)", child.tokens_used);
        if child.state == "running" {
            return Ok(format!("It is still working {tokens}."));
        }
        if child.state == "waiting_approval" {
            let pending = client
                .query_opt(
                    "SELECT call_id, tool FROM thread_tool_calls
                      WHERE thread_id = $1 AND state = 'pending_approval' ORDER BY reply_seq, position LIMIT 1",
                    &[&id],
                )
                .await?;
            return Ok(match pending {
                Some(row) => format!(
                    "It waits for a person to allow a {} call (hearth thread approve {id} {}) {tokens}.",
                    row.get::<_, String>(1),
                    row.get::<_, String>(0)
                ),
                None => format!("It waits for a person {tokens}."),
            });
        }
        let events = client
            .query(
                "SELECT kind, payload FROM thread_events
                  WHERE thread_id = $1 AND kind = ANY($2) ORDER BY seq DESC LIMIT 50",
                &[
                    &id,
                    &[
                        "assistant.message",
                        "turn.completed",
                        "turn.failed",
                        "turn.cancelled",
                        "turn.stopped",
                    ]
                    .as_slice(),
                ],
            )
            .await?;
        let ending = events
            .iter()
            .find(|r| r.get::<_, String>(0) != "assistant.message");
        let answer = events
            .iter()
            .filter(|r| r.get::<_, String>(0) == "assistant.message")
            .find_map(|r| {
                r.get::<_, Value>(1)["text"]
                    .as_str()
                    .filter(|t| !t.trim().is_empty())
                    .map(str::to_owned)
            })
            .unwrap_or_default();
        Ok(
            match ending.map(|r| (r.get::<_, String>(0), r.get::<_, Value>(1))) {
                Some((kind, _)) if kind == "turn.completed" => {
                    format!("It finished {tokens}:\n{}", cap_text(&answer, 8000))
                }
                Some((kind, p)) if kind == "turn.failed" => {
                    format!("It failed {tokens}: {}", p["error"].as_str().unwrap_or(""))
                }
                Some((kind, _)) if kind == "turn.cancelled" => format!("It was stopped {tokens}."),
                Some((_, p)) => format!(
                    "It stopped {tokens}: {}",
                    p["reason"].as_str().unwrap_or("")
                ),
                None => format!("It has not started {tokens}."),
            },
        )
    }

    pub(super) fn access(&self) -> Result<Arc<dyn MachineAccess>> {
        self.inner
            .access
            .get()
            .and_then(Weak::upgrade)
            .ok_or_else(|| Error::Internal("the thread service has no machine access".into()))
    }
}

fn cap_text(text: &str, chars: usize) -> String {
    hearth_optchat::cap_text(text, chars)
}

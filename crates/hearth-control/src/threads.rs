//! Threads: the built-in agent's conversations (docs/plans/slice-threads.md,
//! piece 2: chat only, no tools yet).
//!
//! A thread lives here, in the control plane, as an append-only journal
//! (`thread_events`, whose `seq` clients resume from) and an OptChat memory
//! (what the model sees). A person's message starts a *run*: wait until the
//! memory's view is summarized, send `[system][view + message]` to the
//! model, stream its text to everyone attached, record the answer. The run
//! holds a lease on the thread row, renewed while it works; if this process
//! stops, another (or this one, restarted) takes the expired lease and runs
//! the same message again. Every model call is in the ledger, attempts that
//! died included.

use std::collections::HashMap;
use std::sync::{Arc, Mutex as StdMutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use hearth_optchat::{FALLBACK_AFTER_FAILURES, Limits, LogEntry, MessageKind, Part, Tree, prompts};
use serde::Serialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::sync::{broadcast, watch};
use tokio::task::JoinHandle;
use tokio_postgres::GenericClient;
use uuid::Uuid;

use crate::authz::Action;
use crate::hostrpc::HostRpc;
use crate::ledger::{self, CallFor};
use crate::memory;
use crate::models::{Model, Models};
use crate::principal::Principal;
use crate::service::Control;
use crate::{Error, Result};

/// What the agent is told before its memory. Stable for the life of a
/// thread (it heads the cached prefix); its digest is the thread's profile.
const SYSTEM: &str = "You are the built-in agent of Hearth, a self-hosted platform of persistent \
development machines. You work with the people of one team, in a thread that belongs to one \
of their machines. In this version you can only talk: you cannot run commands, read files or \
change anything on the machine yet, so never claim to have done so. Be direct and specific.";

/// Live updates for attached clients: stored events (with their `seq`) and
/// the model's text as it streams (not stored; the final message is).
#[derive(Clone, Debug, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Live {
    Event(StoredEvent),
    Delta { text: String },
}

#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct StoredEvent {
    pub seq: i64,
    pub at_unix: i64,
    pub actor_kind: String,
    pub actor_user: Option<Uuid>,
    pub kind: String,
    pub payload: Value,
}

#[derive(Clone, Debug, Serialize)]
pub struct Thread {
    pub id: Uuid,
    pub team_id: Uuid,
    pub machine_id: Uuid,
    pub started_by: Uuid,
    pub title: String,
    pub model: String,
    pub mode: String,
    pub state: String,
    pub token_budget: Option<i64>,
    pub tokens_used: i64,
    pub created_at_unix: i64,
    pub updated_at_unix: i64,
}

const THREAD_COLUMNS: &str = "id, team_id, machine_id, started_by, title, model, mode, state, \
    token_budget, tokens_used, extract(epoch FROM created_at)::bigint, \
    extract(epoch FROM updated_at)::bigint";

impl Thread {
    fn from_row(row: &tokio_postgres::Row) -> Thread {
        Thread {
            id: row.get(0),
            team_id: row.get(1),
            machine_id: row.get(2),
            started_by: row.get(3),
            title: row.get(4),
            model: row.get(5),
            mode: row.get(6),
            state: row.get(7),
            token_budget: row.get(8),
            tokens_used: row.get(9),
            created_at_unix: row.get(10),
            updated_at_unix: row.get(11),
        }
    }
}

pub struct NewThread {
    pub message: String,
    pub title: Option<String>,
    pub model: Option<String>,
    pub token_budget: Option<i64>,
}

/// Terminal journal kinds: a run ends with exactly one.
const TERMINAL: [&str; 4] = [
    "turn.completed",
    "turn.failed",
    "turn.cancelled",
    "turn.stopped",
];

#[derive(Clone)]
pub struct Threads {
    inner: Arc<Inner>,
}

struct Inner {
    pool: deadpool_postgres::Pool,
    models: Models,
    /// This process, as a lease owner and ledger owner.
    instance: String,
    lease: Duration,
    limits: Limits,
    hub: StdMutex<HashMap<Uuid, broadcast::Sender<Live>>>,
    runs: StdMutex<HashMap<Uuid, RunHandle>>,
}

struct RunHandle {
    cancel: watch::Sender<Option<Principal>>,
    task: Option<JoinHandle<()>>,
}

/// Why a run ended, and the state it leaves the thread in.
enum Ending {
    /// Answered; already recorded in the same transaction as the answer.
    Completed,
    Failed(String),
    Cancelled(Option<Principal>),
    BudgetStopped,
}

impl Threads {
    pub fn new(pool: deadpool_postgres::Pool, models: Models, lease: Duration) -> Self {
        Self {
            inner: Arc::new(Inner {
                pool,
                models,
                instance: format!("control-{}", Uuid::new_v4().simple()),
                lease,
                limits: Limits::default(),
                hub: StdMutex::new(HashMap::new()),
                runs: StdMutex::new(HashMap::new()),
            }),
        }
    }

    /// The same, with smaller memory limits (tests).
    pub fn with_limits(self, limits: Limits) -> Self {
        let inner = Arc::try_unwrap(self.inner)
            .unwrap_or_else(|_| panic!("with_limits before the service is shared"));
        Self {
            inner: Arc::new(Inner { limits, ..inner }),
        }
    }

    pub fn instance(&self) -> &str {
        &self.inner.instance
    }

    // ---- requests ---------------------------------------------------------

    pub async fn create<R: HostRpc>(
        &self,
        control: &Control<R>,
        who: &Principal,
        team: &str,
        machine: &str,
        new: NewThread,
    ) -> Result<Thread> {
        let user = who
            .user_id()
            .ok_or_else(|| Error::Denied("only people start threads".into()))?;
        let (machine, _host, target) = control
            .machine_for(who, team, machine, Action::CreateThread)
            .await?;
        let model = match &new.model {
            Some(name) => name.clone(),
            None => self
                .inner
                .models
                .default_name()
                .ok_or_else(|| Error::Invalid("no model is configured for threads".into()))?
                .to_owned(),
        };
        if self.inner.models.get(&model).is_none() {
            return Err(Error::Invalid(format!("no model named {model}")));
        }
        check_message(&new.message)?;
        if new.token_budget.is_some_and(|b| b <= 0) {
            return Err(Error::Invalid("token_budget must be positive".into()));
        }
        let title = new
            .title
            .unwrap_or_else(|| title_from(&new.message))
            .trim()
            .to_owned();
        if title.is_empty() || title.chars().count() > 200 {
            return Err(Error::Invalid("a title has 1 to 200 characters".into()));
        }
        let id = Uuid::new_v4();
        let mut client = self.inner.pool.get().await?;
        let tx = client.transaction().await?;
        tx.execute(
            "INSERT INTO threads (id, team_id, machine_id, started_by, title, model, token_budget, profile_digest)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8)",
            &[
                &id,
                &target.team.expect("machine_for sets the team"),
                &machine.id,
                &user,
                &title,
                &model,
                &new.token_budget,
                &profile_digest(),
            ],
        )
        .await?;
        let created = insert_event(
            &*tx,
            id,
            who,
            "thread.created",
            json!({"title": title, "model": model, "mode": "ask", "token_budget": new.token_budget}),
        )
        .await?;
        tx.commit().await?;
        self.publish(id, Live::Event(created));
        control
            .record_ok(
                who,
                Action::CreateThread,
                target.team,
                Some(machine.id),
                json!({"thread": id}),
            )
            .await?;
        self.start_run(id, who, &new.message).await?;
        self.thread(id).await
    }

    /// A person's message: starts a run unless one is running.
    pub async fn message<R: HostRpc>(
        &self,
        control: &Control<R>,
        who: &Principal,
        id: Uuid,
        text: &str,
    ) -> Result<()> {
        let thread = self
            .authorized(control, who, id, Action::MessageThread)
            .await?;
        check_message(text)?;
        self.start_run(id, who, text).await?;
        control
            .record_ok(
                who,
                Action::MessageThread,
                Some(thread.team_id),
                Some(thread.machine_id),
                json!({"thread": id}),
            )
            .await
    }

    pub async fn cancel<R: HostRpc>(
        &self,
        control: &Control<R>,
        who: &Principal,
        id: Uuid,
    ) -> Result<()> {
        let thread = self
            .authorized(control, who, id, Action::CancelThread)
            .await?;
        let sent = {
            let runs = self.inner.runs.lock().unwrap();
            runs.get(&id)
                .map(|run| run.cancel.send(Some(who.clone())).is_ok())
        };
        if sent != Some(true) {
            return Err(Error::Conflict("no turn is running in this thread".into()));
        }
        control
            .record_ok(
                who,
                Action::CancelThread,
                Some(thread.team_id),
                Some(thread.machine_id),
                json!({"thread": id}),
            )
            .await
    }

    /// Change the token budget; a thread stopped by its budget can go on.
    pub async fn set_budget<R: HostRpc>(
        &self,
        control: &Control<R>,
        who: &Principal,
        id: Uuid,
        budget: Option<i64>,
    ) -> Result<Thread> {
        let thread = self
            .authorized(control, who, id, Action::MessageThread)
            .await?;
        if budget.is_some_and(|b| b <= 0) {
            return Err(Error::Invalid("token_budget must be positive".into()));
        }
        {
            let mut client = self.inner.pool.get().await?;
            let tx = client.transaction().await?;
            lock(&*tx, id).await?;
            tx.execute(
                "UPDATE threads SET token_budget = $2, updated_at = clock_timestamp(),
                        state = CASE WHEN state = 'waiting_budget' THEN 'idle' ELSE state END
                  WHERE id = $1",
                &[&id, &budget],
            )
            .await?;
            let event = insert_event(
                &*tx,
                id,
                who,
                "thread.budget",
                json!({"token_budget": budget}),
            )
            .await?;
            tx.commit().await?;
            self.publish(id, Live::Event(event));
        }
        control
            .record_ok(
                who,
                Action::MessageThread,
                Some(thread.team_id),
                Some(thread.machine_id),
                json!({"thread": id, "token_budget": budget}),
            )
            .await?;
        self.thread(id).await
    }

    pub async fn show<R: HostRpc>(
        &self,
        control: &Control<R>,
        who: &Principal,
        id: Uuid,
    ) -> Result<Thread> {
        self.authorized(control, who, id, Action::ViewThread).await
    }

    pub async fn list<R: HostRpc>(
        &self,
        control: &Control<R>,
        who: &Principal,
        team: &str,
        machine: &str,
    ) -> Result<Vec<Thread>> {
        let (machine, _, _) = control
            .machine_for(who, team, machine, Action::ViewThread)
            .await?;
        let client = self.inner.pool.get().await?;
        Ok(client
            .query(
                &format!(
                    "SELECT {THREAD_COLUMNS} FROM threads WHERE machine_id = $1 ORDER BY updated_at DESC"
                ),
                &[&machine.id],
            )
            .await?
            .iter()
            .map(Thread::from_row)
            .collect())
    }

    /// Stored events after `after`, and a receiver for what comes next.
    /// Subscribes first, so nothing falls between the two; a client skips
    /// live events it already has by `seq`.
    pub async fn subscribe<R: HostRpc>(
        &self,
        control: &Control<R>,
        who: &Principal,
        id: Uuid,
        after: i64,
    ) -> Result<(Vec<StoredEvent>, broadcast::Receiver<Live>)> {
        self.authorized(control, who, id, Action::ViewThread)
            .await?;
        let receiver = self.sender(id).subscribe();
        let events = self.events(id, after).await?;
        Ok((events, receiver))
    }

    /// The thread's ledger rows (people with view access see what it cost).
    pub async fn model_calls<R: HostRpc>(
        &self,
        control: &Control<R>,
        who: &Principal,
        id: Uuid,
    ) -> Result<Vec<Value>> {
        self.authorized(control, who, id, Action::ViewThread)
            .await?;
        let client = self.inner.pool.get().await?;
        Ok(client
            .query(
                "SELECT id, purpose, model, outcome, input_tokens, output_tokens, cache_read_tokens,
                        cache_write_tokens, cost_micros, error,
                        extract(epoch FROM started_at)::bigint
                   FROM model_calls WHERE thread_id = $1 ORDER BY id",
                &[&id],
            )
            .await?
            .iter()
            .map(|r| {
                json!({
                    "id": r.get::<_, i64>(0),
                    "purpose": r.get::<_, String>(1),
                    "model": r.get::<_, String>(2),
                    "outcome": r.get::<_, Option<String>>(3),
                    "input_tokens": r.get::<_, Option<i64>>(4),
                    "output_tokens": r.get::<_, Option<i64>>(5),
                    "cache_read_tokens": r.get::<_, Option<i64>>(6),
                    "cache_write_tokens": r.get::<_, Option<i64>>(7),
                    "cost_micros": r.get::<_, Option<i64>>(8),
                    "error": r.get::<_, Option<String>>(9),
                    "started_at_unix": r.get::<_, i64>(10),
                })
            })
            .collect())
    }

    // ---- recovery ---------------------------------------------------------

    /// Take over runs whose lease expired (their process stopped), mark the
    /// model calls they left unfinished `abandoned`, and run their message
    /// again. Called on start and then periodically. Returns how many.
    pub async fn recover(&self) -> Result<usize> {
        let client = self.inner.pool.get().await?;
        let lease = lease_interval(self.inner.lease);
        let taken = client
            .query(
                "UPDATE threads SET lease_owner = $1, lease_expires_at = clock_timestamp() + make_interval(secs => $2)
                  WHERE state = 'running' AND lease_expires_at < clock_timestamp()
                  RETURNING id",
                &[&self.inner.instance, &lease],
            )
            .await?;
        let mut resumed = 0;
        for row in taken {
            let id: Uuid = row.get(0);
            client
                .execute(
                    "UPDATE model_calls SET outcome = 'abandoned', finished_at = clock_timestamp(),
                            error = 'the control plane stopped during the call'
                      WHERE thread_id = $1 AND outcome IS NULL AND owner <> $2",
                    &[&id, &self.inner.instance],
                )
                .await?;
            match pending_message(&**client, id).await? {
                Some((user, text)) => {
                    self.append(
                        id,
                        &Principal::System,
                        "turn.resumed",
                        json!({"reason": "the control plane that ran this turn stopped"}),
                    )
                    .await?;
                    self.spawn_run(id, user, text, true);
                    resumed += 1;
                }
                None => {
                    // It stopped after recording the end, before letting go.
                    client
                        .execute(
                            "UPDATE threads SET state = 'idle', lease_owner = NULL, lease_expires_at = NULL
                              WHERE id = $1 AND lease_owner = $2",
                            &[&id, &self.inner.instance],
                        )
                        .await?;
                }
            }
        }
        Ok(resumed)
    }

    /// Stop every run of this process without letting go of anything, as
    /// a crash would. For tests of recovery only.
    #[doc(hidden)]
    pub fn crash_for_tests(&self) {
        for (_, run) in self.inner.runs.lock().unwrap().drain() {
            if let Some(task) = run.task {
                task.abort();
            }
        }
    }

    /// Wait until no run of this process is in flight (tests).
    #[doc(hidden)]
    pub async fn idle_for_tests(&self) {
        loop {
            if self.inner.runs.lock().unwrap().is_empty() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    // ---- internals ----------------------------------------------------------

    async fn authorized<R: HostRpc>(
        &self,
        control: &Control<R>,
        who: &Principal,
        id: Uuid,
        action: Action,
    ) -> Result<Thread> {
        let thread = self.thread(id).await?;
        control
            .require_on(who, action, thread.team_id, thread.machine_id)
            .await?;
        Ok(thread)
    }

    async fn thread(&self, id: Uuid) -> Result<Thread> {
        let client = self.inner.pool.get().await?;
        client
            .query_opt(
                &format!("SELECT {THREAD_COLUMNS} FROM threads WHERE id = $1"),
                &[&id],
            )
            .await?
            .map(|row| Thread::from_row(&row))
            .ok_or_else(|| Error::NotFound(format!("no thread {id}")))
    }

    async fn events(&self, id: Uuid, after: i64) -> Result<Vec<StoredEvent>> {
        let client = self.inner.pool.get().await?;
        Ok(client
            .query(
                "SELECT seq, extract(epoch FROM at)::bigint, actor_kind, actor_user, kind, payload
                   FROM thread_events WHERE thread_id = $1 AND seq > $2 ORDER BY seq",
                &[&id, &after],
            )
            .await?
            .iter()
            .map(event_from_row)
            .collect())
    }

    /// Append one event under the thread's row lock, then publish it.
    async fn append(
        &self,
        id: Uuid,
        actor: &Principal,
        kind: &str,
        payload: Value,
    ) -> Result<StoredEvent> {
        let mut client = self.inner.pool.get().await?;
        let tx = client.transaction().await?;
        lock(&*tx, id).await?;
        let event = insert_event(&*tx, id, actor, kind, payload).await?;
        tx.commit().await?;
        self.publish(id, Live::Event(event.clone()));
        Ok(event)
    }

    fn sender(&self, id: Uuid) -> broadcast::Sender<Live> {
        self.inner
            .hub
            .lock()
            .unwrap()
            .entry(id)
            .or_insert_with(|| broadcast::channel(1024).0)
            .clone()
    }

    fn publish(&self, id: Uuid, live: Live) {
        // No receivers is fine: nobody is attached.
        let _ = self.sender(id).send(live);
    }

    /// Claim the thread for a run (refused while one runs or the budget is
    /// spent), record the message, and start.
    async fn start_run(&self, id: Uuid, who: &Principal, text: &str) -> Result<()> {
        let user = who
            .user_id()
            .ok_or_else(|| Error::Denied("only people send messages".into()))?;
        let mut client = self.inner.pool.get().await?;
        let tx = client.transaction().await?;
        let state: String = tx
            .query_one("SELECT state FROM threads WHERE id = $1 FOR UPDATE", &[&id])
            .await?
            .get(0);
        match state.as_str() {
            "running" => return Err(Error::Conflict("a turn is running in this thread".into())),
            "waiting_budget" => {
                return Err(Error::Conflict(
                    "this thread used its token budget; raise it to go on".into(),
                ));
            }
            _ => {}
        }
        tx.execute(
            "UPDATE threads SET state = 'running', lease_owner = $2,
                    lease_expires_at = clock_timestamp() + make_interval(secs => $3), updated_at = clock_timestamp()
              WHERE id = $1",
            &[&id, &self.inner.instance, &lease_interval(self.inner.lease)],
        )
        .await?;
        let event = insert_event(&*tx, id, who, "user.message", json!({"text": text})).await?;
        tx.commit().await?;
        self.publish(id, Live::Event(event));
        self.spawn_run(id, user, text.to_owned(), false);
        Ok(())
    }

    fn spawn_run(&self, id: Uuid, user: Uuid, text: String, resumed: bool) {
        let (cancel, cancelled) = watch::channel(None);
        let this = self.clone();
        let mut runs = self.inner.runs.lock().unwrap();
        let task = tokio::spawn(async move {
            this.run(id, user, text, resumed, cancelled).await;
            this.inner.runs.lock().unwrap().remove(&id);
        });
        runs.insert(
            id,
            RunHandle {
                cancel,
                task: Some(task),
            },
        );
    }

    async fn run(
        &self,
        id: Uuid,
        user: Uuid,
        text: String,
        resumed: bool,
        mut cancelled: watch::Receiver<Option<Principal>>,
    ) {
        // Dropped with this future, so a run that dies (or is aborted) stops
        // renewing its lease and another control plane can take over.
        let _renewer = AbortOnDrop(self.renew_lease(id));
        let ending = match self
            .run_turn(id, user, &text, resumed, &mut cancelled)
            .await
        {
            Ok(ending) => ending,
            Err(err) => Ending::Failed(err.to_string()),
        };
        if matches!(ending, Ending::Completed) {
            return;
        }
        if let Err(err) = self.finish(id, user, &text, ending).await {
            eprintln!("hearth-control: thread {id}: could not record the end of a turn: {err}");
        }
    }

    fn renew_lease(&self, id: Uuid) -> JoinHandle<()> {
        let this = self.clone();
        tokio::spawn(async move {
            let every = this.inner.lease / 3;
            loop {
                tokio::time::sleep(every).await;
                let Ok(client) = this.inner.pool.get().await else {
                    continue;
                };
                let _ = client
                    .execute(
                        "UPDATE threads SET lease_expires_at = clock_timestamp() + make_interval(secs => $3)
                          WHERE id = $1 AND lease_owner = $2",
                        &[&id, &this.inner.instance, &lease_interval(this.inner.lease)],
                    )
                    .await;
            }
        })
    }

    async fn run_turn(
        &self,
        id: Uuid,
        user: Uuid,
        text: &str,
        resumed: bool,
        cancelled: &mut watch::Receiver<Option<Principal>>,
    ) -> Result<Ending> {
        let thread = self.thread(id).await?;
        if thread
            .token_budget
            .is_some_and(|budget| thread.tokens_used >= budget)
        {
            return Ok(Ending::BudgetStopped);
        }
        let model = self.inner.models.get(&thread.model).ok_or_else(|| {
            Error::Invalid(format!("model {} is no longer configured", thread.model))
        })?;
        let mut tree = {
            let client = self.inner.pool.get().await?;
            memory::load(&**client, id, self.inner.limits).await?
        };
        if let Some(ending) = self.summarize(&thread, user, &mut tree, cancelled).await? {
            return Ok(ending);
        }
        let view = tree.render().map_err(|u| {
            Error::Internal(format!("view still has {} unbuilt lines", u.parts.len()))
        })?;
        self.append(
            id,
            &Principal::System,
            "turn.started",
            json!({
                "model": thread.model,
                "resumed": resumed,
                "memory_messages": tree.len(),
                "view_lines": tree.view().len(),
                "view_bytes": view.len(),
                "view_sha256": hex(&Sha256::digest(view.as_bytes())),
                "view_parts": memory::parts_to_json(tree.view()),
            }),
        )
        .await?;

        let system = format!("{SYSTEM}\n\n{}", prompts::VIEW_DOC);
        let prompt = format!("{view}\n\n{text}");
        let call = self
            .ledger_start(&thread, user, "turn", &thread.model)
            .await?;
        let publisher = self.clone();
        let mut on_delta = move |delta: &str| {
            publisher.publish(
                id,
                Live::Delta {
                    text: delta.to_owned(),
                },
            );
        };
        let key = format!("thread-{id}:{call}");
        let outcome = tokio::select! {
            reply = model.complete(&system, &prompt, &key, &mut on_delta) => reply,
            by = wait_cancelled(cancelled) => {
                self.ledger_finish(call, ledger::Outcome::Cancelled, None, None).await?;
                return Ok(Ending::Cancelled(by));
            }
        };
        match outcome {
            Ok(reply) => {
                // One transaction: the ledger row, the tokens, the answer,
                // the memory and the end. A crash leaves all or none, so a
                // resumed run never answers twice.
                let mut client = self.inner.pool.get().await?;
                let tx = client.transaction().await?;
                lock(&*tx, id).await?;
                ledger::finish(&*tx, call, ledger::Outcome::Ok, Some(&reply.usage), None).await?;
                tx.execute(
                    "UPDATE threads SET tokens_used = tokens_used + $2 WHERE id = $1",
                    &[&id, &reply.usage.total_tokens],
                )
                .await?;
                let answer = insert_event(
                    &*tx,
                    id,
                    &Principal::System,
                    "assistant.message",
                    json!({
                        "text": reply.text,
                        "truncated": reply.truncated,
                        "usage": {
                            "input_tokens": reply.usage.input_tokens,
                            "output_tokens": reply.usage.output_tokens,
                            "cache_read_tokens": reply.usage.cache_read_tokens,
                            "cache_write_tokens": reply.usage.cache_write_tokens,
                            "cost_micros": reply.usage.cost_micros,
                        },
                    }),
                )
                .await?;
                memory::append(
                    &*tx,
                    id,
                    &mut tree,
                    vec![
                        LogEntry::new(MessageKind::User, text, now()),
                        LogEntry::new(MessageKind::Talk, reply.text, now()),
                    ],
                )
                .await?;
                let done =
                    insert_event(&*tx, id, &Principal::System, "turn.completed", json!({})).await?;
                let released = tx
                    .execute(
                        "UPDATE threads SET state = 'idle', lease_owner = NULL, lease_expires_at = NULL,
                                updated_at = clock_timestamp()
                          WHERE id = $1 AND lease_owner = $2",
                        &[&id, &self.inner.instance],
                    )
                    .await?;
                if released != 1 {
                    // Another control plane took the thread over; its run wins.
                    return Err(Error::Conflict("this run lost its lease".into()));
                }
                tx.commit().await?;
                self.publish(id, Live::Event(answer));
                self.publish(id, Live::Event(done));
                Ok(Ending::Completed)
            }
            Err(error) => {
                self.ledger_finish(call, ledger::Outcome::Error, None, Some(&error))
                    .await?;
                Ok(Ending::Failed(format!("the model call failed: {error}")))
            }
        }
    }

    /// Build summaries until every view line has one and no batch is left
    /// half done, so the view the model gets is complete and in budget.
    /// Returns an ending if the run was cancelled meanwhile.
    async fn summarize(
        &self,
        thread: &Thread,
        user: Uuid,
        tree: &mut Tree,
        cancelled: &mut watch::Receiver<Option<Principal>>,
    ) -> Result<Option<Ending>> {
        let mut failures: HashMap<Part, u32> = HashMap::new();
        loop {
            let plan = tree.plan(4, &Default::default());
            {
                let client = self.inner.pool.get().await?;
                for resolved in &plan.verbatim {
                    memory::save_node(&**client, thread.id, resolved).await?;
                }
                if !plan.verbatim.is_empty() {
                    memory::save_view(&**client, thread.id, tree).await?;
                }
            }
            let needed = tree.pending() > 0 || tree.view_target().is_some();
            if plan.build.is_empty() || !needed {
                if tree.pending() > 0 {
                    return Err(Error::Internal(format!(
                        "thread {} memory cannot be summarized: {} lines have no source",
                        thread.id,
                        tree.pending()
                    )));
                }
                return Ok(None);
            }
            let compressor = self
                .inner
                .models
                .compressor()
                .ok_or_else(|| Error::Invalid("no compressor model is configured".into()))?;
            for part in plan.build {
                let request = tree
                    .request(part)
                    .ok_or_else(|| Error::Internal(format!("no sources for {part:?}")))?;
                let call = self
                    .ledger_start(thread, user, "compress", &compressor.config.name)
                    .await?;
                let key = format!("thread-{}:{call}", thread.id);
                let mut ignore = |_: &str| {};
                let reply = tokio::select! {
                    reply = compressor.complete(request.system, &request.user, &key, &mut ignore) => reply,
                    by = wait_cancelled(cancelled) => {
                        self.ledger_finish(call, ledger::Outcome::Cancelled, None, None).await?;
                        return Ok(Some(Ending::Cancelled(by)));
                    }
                };
                let resolved = match reply {
                    Ok(reply) => {
                        self.ledger_finish(call, ledger::Outcome::Ok, Some(&reply.usage), None)
                            .await?;
                        self.add_tokens(thread.id, reply.usage.total_tokens).await?;
                        let (line, source) = tree.line_from_reply(part, &reply.text);
                        tree.resolve(part, line, source)
                    }
                    Err(error) => {
                        self.ledger_finish(call, ledger::Outcome::Error, None, Some(&error))
                            .await?;
                        let count = failures.entry(part).or_default();
                        *count += 1;
                        if *count < FALLBACK_AFTER_FAILURES {
                            tokio::time::sleep(Duration::from_millis(50 * u64::from(*count))).await;
                            continue;
                        }
                        tree.give_up(part)
                    }
                };
                let client = self.inner.pool.get().await?;
                memory::save_node(&**client, thread.id, &resolved).await?;
                memory::save_view(&**client, thread.id, tree).await?;
            }
        }
    }

    /// Record the end, put the person's message into memory when the model
    /// did not answer it, and let go of the thread.
    async fn finish(&self, id: Uuid, _user: Uuid, text: &str, ending: Ending) -> Result<()> {
        let mut client = self.inner.pool.get().await?;
        let (kind, actor, payload, state) = match &ending {
            Ending::Completed => return Ok(()),
            Ending::Failed(error) => (
                "turn.failed",
                Principal::System,
                json!({"error": error}),
                "idle",
            ),
            Ending::Cancelled(by) => (
                "turn.cancelled",
                by.clone().unwrap_or(Principal::System),
                json!({}),
                "idle",
            ),
            Ending::BudgetStopped => (
                "turn.stopped",
                Principal::System,
                json!({"reason": "the thread used its token budget"}),
                "waiting_budget",
            ),
        };
        let tx = client.transaction().await?;
        lock(&*tx, id).await?;
        // The person said it; the memory keeps it even without an answer.
        let mut tree = memory::load(&*tx, id, self.inner.limits).await?;
        memory::append(
            &*tx,
            id,
            &mut tree,
            vec![LogEntry::new(MessageKind::User, text, now())],
        )
        .await?;
        let event = insert_event(&*tx, id, &actor, kind, payload).await?;
        tx.execute(
            "UPDATE threads SET state = $3, lease_owner = NULL, lease_expires_at = NULL,
                    updated_at = clock_timestamp()
              WHERE id = $1 AND lease_owner = $2",
            &[&id, &self.inner.instance, &state],
        )
        .await?;
        tx.commit().await?;
        self.publish(id, Live::Event(event));
        Ok(())
    }

    async fn add_tokens(&self, id: Uuid, tokens: i64) -> Result<()> {
        let client = self.inner.pool.get().await?;
        client
            .execute(
                "UPDATE threads SET tokens_used = tokens_used + $2 WHERE id = $1",
                &[&id, &tokens],
            )
            .await?;
        Ok(())
    }

    async fn ledger_start(
        &self,
        thread: &Thread,
        user: Uuid,
        purpose: &str,
        model: &str,
    ) -> Result<i64> {
        let client = self.inner.pool.get().await?;
        ledger::start(
            &**client,
            CallFor {
                thread: thread.id,
                team: thread.team_id,
                machine: thread.machine_id,
                user,
                purpose,
                model,
                owner: &self.inner.instance,
            },
        )
        .await
    }

    async fn ledger_finish(
        &self,
        call: i64,
        outcome: ledger::Outcome,
        usage: Option<&crate::models::Usage>,
        error: Option<&str>,
    ) -> Result<()> {
        let client = self.inner.pool.get().await?;
        ledger::finish(&**client, call, outcome, usage, error).await
    }

    /// For tests that need a model directly.
    #[doc(hidden)]
    pub fn model(&self, name: &str) -> Option<Arc<Model>> {
        self.inner.models.get(name)
    }
}

struct AbortOnDrop(JoinHandle<()>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// The message of a run that has not ended: the last `user.message` after
/// the last terminal event, with its sender.
async fn pending_message(client: &impl GenericClient, id: Uuid) -> Result<Option<(Uuid, String)>> {
    let row = client
        .query_opt(
            "SELECT actor_user, payload->>'text' FROM thread_events
              WHERE thread_id = $1 AND kind = 'user.message'
                AND seq > coalesce((SELECT max(seq) FROM thread_events
                                     WHERE thread_id = $1 AND kind = ANY($2)), 0)
              ORDER BY seq DESC LIMIT 1",
            &[&id, &TERMINAL.as_slice()],
        )
        .await?;
    Ok(row.and_then(|r| Some((r.get::<_, Option<Uuid>>(0)?, r.get::<_, Option<String>>(1)?))))
}

/// Take the thread's row lock for the rest of the transaction: every
/// journal append happens under it, so seqs never collide.
async fn lock(tx: &impl GenericClient, id: Uuid) -> Result<()> {
    tx.query_one("SELECT 1 FROM threads WHERE id = $1 FOR UPDATE", &[&id])
        .await?;
    Ok(())
}

/// Append one journal event. Call it holding the thread's row lock
/// ([`lock`]); the retry covers a writer that did not.
async fn insert_event(
    client: &impl GenericClient,
    thread: Uuid,
    actor: &Principal,
    kind: &str,
    payload: Value,
) -> Result<StoredEvent> {
    let (actor_kind, actor_user) = match actor {
        Principal::User { id, .. } => ("user", Some(*id)),
        Principal::System | Principal::LocalAdmin => ("system", None),
    };
    let mut tries = 0;
    loop {
        let result = client
            .query_one(
                "INSERT INTO thread_events (thread_id, seq, actor_kind, actor_user, kind, payload)
                 VALUES ($1, (SELECT coalesce(max(seq), 0) + 1 FROM thread_events WHERE thread_id = $1),
                         $2, $3, $4, $5)
                 RETURNING seq, extract(epoch FROM at)::bigint, actor_kind, actor_user, kind, payload",
                &[&thread, &actor_kind, &actor_user, &kind, &payload],
            )
            .await;
        match result {
            Ok(row) => return Ok(event_from_row(&row)),
            // Two writers took the same next seq; the loser takes the one after.
            Err(err)
                if tries < 5
                    && err.code() == Some(&tokio_postgres::error::SqlState::UNIQUE_VIOLATION) =>
            {
                tries += 1;
            }
            Err(err) => return Err(err.into()),
        }
    }
}

fn event_from_row(row: &tokio_postgres::Row) -> StoredEvent {
    StoredEvent {
        seq: row.get(0),
        at_unix: row.get(1),
        actor_kind: row.get(2),
        actor_user: row.get(3),
        kind: row.get(4),
        payload: row.get(5),
    }
}

async fn wait_cancelled(cancelled: &mut watch::Receiver<Option<Principal>>) -> Option<Principal> {
    loop {
        if cancelled.changed().await.is_err() {
            // The sender is gone: nobody can cancel any more.
            std::future::pending::<()>().await;
        }
        if let Some(by) = cancelled.borrow().clone() {
            return Some(by);
        }
    }
}

fn check_message(text: &str) -> Result<()> {
    if text.trim().is_empty() {
        return Err(Error::Invalid("a message needs text".into()));
    }
    if text.len() > 200_000 {
        return Err(Error::Invalid("a message has at most 200,000 bytes".into()));
    }
    Ok(())
}

fn title_from(message: &str) -> String {
    let first = message
        .lines()
        .find(|l| !l.trim().is_empty())
        .unwrap_or("thread");
    let title: String = first.trim().chars().take(80).collect();
    if title.is_empty() {
        "thread".into()
    } else {
        title
    }
}

/// Digest of everything that shapes the agent: the system text, the view
/// doc and the compressor prompt.
fn profile_digest() -> String {
    let mut hash = Sha256::new();
    for part in [SYSTEM, prompts::VIEW_DOC, prompts::COMPACT, prompts::SCALE] {
        hash.update((part.len() as u64).to_be_bytes());
        hash.update(part.as_bytes());
    }
    format!("sha256:{}", hex(&hash.finalize()))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Seconds, for `make_interval(secs => …)`.
fn lease_interval(lease: Duration) -> f64 {
    lease.as_secs_f64()
}

fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

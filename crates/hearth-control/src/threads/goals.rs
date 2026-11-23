//! Goal runs (docs/plans/boards-and-goal-waves.md, phase 2): waves of fresh
//! threads, each started from a goal a person accepted, with a review thread
//! after each wave proposing the next goal.
//!
//! - **A run owns a board.** Its goals, decisions and wave reports are posts
//!   in the board's hash chain; its budget is the board's.
//! - **Nothing starts a wave but a person's decision.** Accepting a goal posts
//!   a `decision`, reserves the wave's tokens from the board under the
//!   board's row lock, and marks the goal pending, in one transaction. The
//!   runner starts a wave only from that pending goal, and the database
//!   refuses to record a wave no person's decision accepted
//!   (`goal_threads_accepted`, migration 68).
//! - **The review proposes, and only proposes.** Its `propose_goal` tool
//!   posts a `goal` with the control plane's mechanical checks: well formed,
//!   within the tokens left, and no secret any published redaction profile
//!   finds. The checks never claim a goal is good; a person reads the reports
//!   and decides. Phase 3 adds standing grants.
//! - **The exit check ends a run,** as a loop's does: the model saying it is
//!   done does not.

use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;

use super::boards::{self, Author, NewBoard};
use super::loops::{Checked, cut_end};
use super::{NewThread, Origin, Thread, Threads, check_mode, check_verify};
use crate::audit::{self, Event, Outcome};
use crate::authz::Action;
use crate::db::GenericClient;
use crate::hostrpc::HostRpc;
use crate::principal::Principal;
use crate::service::Control;
use crate::tools;
use crate::{Error, Result};

/// A thread in these states still works; any other state has ended.
const ACTIVE: [&str; 2] = ["running", "waiting_approval"];
/// How long a runner holds a run while it checks a wave.
const CHECKING_SECS: i64 = 900;
const DEFAULT_REVIEW: &str = "Compare this wave's report with the goal it started from. Say on the \
board what changed and what is still missing, then propose one next goal that moves the run's \
exit check toward passing.";

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NewGoalRun {
    /// The board's name.
    pub name: String,
    /// The board's budget: every wave and review together.
    pub token_budget: i64,
    #[serde(default)]
    pub workdir: Option<String>,
    /// The first goal, and the tokens its wave may use. It waits for a
    /// person's decision like any other.
    pub goal: String,
    pub tokens: i64,
    pub exit: String,
    #[serde(default)]
    pub verify: Option<String>,
    pub max_waves: i32,
    #[serde(default)]
    pub review: Option<String>,
    pub review_tokens: i64,
    #[serde(default)]
    pub mode: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
}

/// A person's goal for the next wave.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NewGoal {
    pub goal: String,
    pub tokens: i64,
}

/// What a run's thread is to it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Role {
    Wave,
    Review,
}

impl Role {
    fn as_str(self) -> &'static str {
        match self {
            Role::Wave => "wave",
            Role::Review => "review",
        }
    }
}

/// A run's thread as it is created: which run, which wave, and, for a wave,
/// the accepted goal it starts from.
#[derive(Clone, Debug)]
pub(crate) struct GoalThread {
    pub run: Uuid,
    pub wave: i32,
    pub role: Role,
    pub goal_seq: Option<i64>,
}

impl GoalThread {
    /// The board tools this thread is offered.
    pub fn tools(&self) -> Vec<tools::Spec> {
        tools::goal_specs(self.role == Role::Review)
    }

    /// What its creation event records.
    pub fn record(&self) -> Value {
        json!({"id": self.run, "wave": self.wave, "role": self.role.as_str(),
               "goal": self.goal_seq})
    }
}

/// Link a new thread to its run, in the thread's creation transaction. The
/// database refuses a wave whose goal no person accepted.
pub(super) async fn bind_thread(
    tx: &impl GenericClient,
    thread: Uuid,
    g: &GoalThread,
) -> Result<()> {
    tx.execute(
        "INSERT INTO goal_threads (thread_id, goal_run_id, wave, role, goal_seq)
         VALUES ($1, $2, $3, $4, $5)",
        &[&thread, &g.run, &g.wave, &g.role.as_str(), &g.goal_seq],
    )
    .await?;
    Ok(())
}

/// A run as stored.
struct Run {
    id: Uuid,
    team: Uuid,
    machine: Uuid,
    board: Uuid,
    started_by: Uuid,
    exit: String,
    verify: Option<String>,
    max_waves: i32,
    review: String,
    review_tokens: i64,
    mode: String,
    model: Option<String>,
    state: String,
    stage: String,
    waves: i32,
    pending_goal: Option<i64>,
    pending_tokens: Option<i64>,
}

const RUN_COLUMNS: &str = "id, team_id, machine_id, board_id, started_by, exit, verify, max_waves, \
    review, review_tokens, mode, model, state, stage, waves, pending_goal, pending_tokens";

impl Run {
    fn from_row(r: &tokio_postgres::Row) -> Self {
        Self {
            id: r.get(0),
            team: r.get(1),
            machine: r.get(2),
            board: r.get(3),
            started_by: r.get(4),
            exit: r.get(5),
            verify: r.get(6),
            max_waves: r.get(7),
            review: r.get(8),
            review_tokens: r.get(9),
            mode: r.get(10),
            model: r.get(11),
            state: r.get(12),
            stage: r.get(13),
            waves: r.get(14),
            pending_goal: r.get(15),
            pending_tokens: r.get(16),
        }
    }

    fn starter(&self) -> Principal {
        Principal::User {
            id: self.started_by,
            instance_admin: false,
            via: crate::principal::Via::Internal,
        }
    }

    fn ended(&self) -> bool {
        matches!(
            self.state.as_str(),
            "passed" | "exhausted" | "stopped" | "failed"
        )
    }
}

async fn load(client: &impl GenericClient, id: Uuid, lock: bool) -> Result<Run> {
    let lock = if lock { " FOR UPDATE" } else { "" };
    client
        .query_opt(
            &format!("SELECT {RUN_COLUMNS} FROM goal_runs WHERE id = $1{lock}"),
            &[&id],
        )
        .await?
        .map(|r| Run::from_row(&r))
        .ok_or_else(|| Error::NotFound(format!("no goal run {id}")))
}

/// The tokens the board has not reserved, read under its row lock: the same
/// lock every post takes, so a reservation and its post never disagree.
async fn tokens_left(tx: &impl GenericClient, board: Uuid) -> Result<i64> {
    Ok(tx
        .query_one(
            "SELECT tokens_budget - tokens_reserved FROM boards WHERE id = $1 FOR UPDATE",
            &[&board],
        )
        .await?
        .get(0))
}

async fn reserve(tx: &impl GenericClient, board: Uuid, tokens: i64) -> Result<()> {
    tx.execute(
        "UPDATE boards SET tokens_reserved = tokens_reserved + $2 WHERE id = $1",
        &[&board, &tokens],
    )
    .await?;
    Ok(())
}

/// The mechanical checks on a proposed goal: well formed, within the tokens
/// left, and no secret a published redaction profile finds. `passed` is
/// whether all three hold. They say nothing about whether the goal is good.
async fn goal_checks(
    client: &impl GenericClient,
    goal: &str,
    tokens: i64,
    left: i64,
) -> Result<Value> {
    let lint = if goal.trim().is_empty() || goal.chars().count() > boards::MAX_POST_CHARS {
        Some(format!(
            "a goal is 1 to {} characters",
            boards::MAX_POST_CHARS
        ))
    } else if goal
        .chars()
        .any(|c| c.is_control() && c != '\n' && c != '\t')
    {
        Some("a goal holds no control characters but newlines and tabs".to_owned())
    } else {
        None
    };
    let budget = if tokens < 1 {
        Some("a wave needs at least 1 token".to_owned())
    } else if tokens > left {
        Some(format!("{tokens} tokens asked, {left} left"))
    } else {
        None
    };
    let mut rules: Vec<String> = Vec::new();
    let profiles: Vec<Uuid> = client
        .query(
            "SELECT id FROM redaction_profiles WHERE status = 'published' ORDER BY id",
            &[],
        )
        .await?
        .iter()
        .map(|r| r.get(0))
        .collect();
    for profile in &profiles {
        let (_, matcher) = crate::redaction::profiles::load(client, *profile).await?;
        for finding in matcher.find(goal) {
            if !rules.contains(&finding.rule) {
                rules.push(finding.rule);
            }
        }
    }
    let data =
        (!rules.is_empty()).then(|| format!("found by redaction rules: {}", rules.join(", ")));
    Ok(json!({
        "passed": lint.is_none() && budget.is_none() && data.is_none(),
        "lint": lint,
        "budget": budget,
        "data": data,
        "tokens": tokens,
        "profiles": profiles.len(),
    }))
}

/// End a run: its final state and why, audited.
async fn settle(tx: &impl GenericClient, run: &Run, state: &str, reason: &str) -> Result<()> {
    let reason = cut_end(reason, 2000);
    tx.execute(
        "UPDATE goal_runs SET state = $2, reason = $3, ended_at = clock_timestamp(), stage = 'decide',
                pending_goal = NULL, pending_tokens = NULL, checking_until = NULL
          WHERE id = $1",
        &[&run.id, &state, &reason],
    )
    .await?;
    audit::record(
        tx,
        Event {
            actor: &Principal::System,
            action: "goal_run.end",
            outcome: Outcome::Ok,
            team: Some(run.team),
            machine: Some(run.machine),
            host: None,
            detail: json!({"goal_run": run.id, "state": state, "reason": reason}),
        },
    )
    .await
}

/// What every wave's system text says about its run.
fn wave_preamble(run: &Run, name: &str, workdir: &str, wave: i32) -> String {
    format!(
        "You are wave {wave} of a goal run on the board \"{name}\". Your first message is the goal \
         a person accepted for this wave. When you finish, Hearth runs `{exit}` in {workdir}. The run \
         ends only when that command exits 0, when it reaches {max} waves or its token budget, or \
         when a person stops it; saying you are done does not end it. Read what earlier waves and \
         people wrote with board_read, and leave notes for the review and the next wave with \
         board_post.",
        exit = run.exit,
        max = run.max_waves,
    )
}

/// What every review thread's system text says.
fn review_preamble(run: &Run, name: &str, wave: i32) -> String {
    format!(
        "You review wave {wave} of a goal run on the board \"{name}\". {instructions}\n\nRead the \
         board with board_read. Propose the next wave's goal with propose_goal, with the tokens it \
         needs. Hearth checks only that a goal is well formed, fits the tokens left and holds no \
         secret; a person decides whether it runs. You cannot start a wave, and you are not here \
         to change files.",
        instructions = run.review,
    )
}

impl Threads {
    /// Start a goal run on a machine: its board, and its first goal, which
    /// waits for a person's decision like any other.
    pub async fn start_goal_run<R: HostRpc>(
        &self,
        control: &Control<R>,
        who: &Principal,
        team: &str,
        machine: &str,
        new: NewGoalRun,
    ) -> Result<Value> {
        let user = who
            .user_id()
            .ok_or_else(|| Error::Denied("only people start goal runs".into()))?;
        let (machine, _, _) = control
            .machine_for(who, team, machine, Action::CreateThread)
            .await?;
        if new.exit.trim().is_empty() || new.exit.len() > 4096 {
            return Err(Error::Invalid(
                "exit is a command of 1 to 4096 bytes".into(),
            ));
        }
        let verify = new.verify.filter(|v| !v.is_empty());
        check_verify(verify.as_deref())?;
        if !(1..=100).contains(&new.max_waves) {
            return Err(Error::Invalid("max_waves is 1 to 100".into()));
        }
        let review = new.review.unwrap_or_else(|| DEFAULT_REVIEW.into());
        if review.trim().is_empty() || review.chars().count() > 4000 {
            return Err(Error::Invalid("review is 1 to 4,000 characters".into()));
        }
        if new.review_tokens <= 0 {
            return Err(Error::Invalid("review_tokens must be positive".into()));
        }
        let mode = who
            .mode_for_token(new.mode)?
            .unwrap_or_else(|| "auto".into());
        check_mode(&mode)?;
        if mode == "auto" {
            who.require_recent_sign_in("Auto mode on a goal run")?;
        }
        if let Some(name) = &new.model
            && self.inner.models.get(name).is_none()
        {
            return Err(Error::Invalid(format!("no model named {name}")));
        }
        let id = Uuid::new_v4();
        let mut client = self.inner.pool.get().await?;
        let tx = client.transaction().await?;
        let board = NewBoard {
            name: new.name,
            token_budget: new.token_budget,
            workdir: new.workdir,
        };
        let board = boards::insert(&tx, who, machine.team_id, machine.id, user, &board).await?;
        tx.execute(
            "INSERT INTO goal_runs (id, team_id, machine_id, board_id, started_by, exit, verify,
                                    max_waves, review, review_tokens, mode, model)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12)",
            &[
                &id,
                &machine.team_id,
                &machine.id,
                &board,
                &user,
                &new.exit,
                &verify,
                &new.max_waves,
                &review,
                &new.review_tokens,
                &mode,
                &new.model,
            ],
        )
        .await?;
        let left = tokens_left(&tx, board).await?;
        let checks = goal_checks(&tx, &new.goal, new.tokens, left).await?;
        let seq = boards::post(
            &tx,
            board,
            Author::Person(user),
            "goal",
            &new.goal,
            Some(&checks),
        )
        .await?;
        audit::record(
            &tx,
            Event {
                actor: who,
                action: "goal_run.start",
                outcome: Outcome::Ok,
                team: Some(machine.team_id),
                machine: Some(machine.id),
                host: None,
                detail: json!({"goal_run": id, "board": board, "goal": seq,
                               "max_waves": new.max_waves}),
            },
        )
        .await?;
        tx.commit().await?;
        drop(client);
        self.goal_run_json(id).await
    }

    /// The machine's goal runs, newest first, without their posts.
    pub async fn goal_runs<R: HostRpc>(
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
                "SELECT id FROM goal_runs WHERE machine_id = $1 ORDER BY created_at DESC LIMIT 100",
                &[&machine.id],
            )
            .await?
            .iter()
            .map(|r| r.get(0))
            .collect();
        drop(client);
        let mut runs = Vec::new();
        for id in ids {
            let mut run = self.goal_run_json(id).await?;
            if let Some(board) = run["board"].as_object_mut() {
                board.remove("posts");
            }
            runs.push(run);
        }
        Ok(runs)
    }

    /// One goal run, with its board's posts and its threads.
    pub async fn goal_run<R: HostRpc>(
        &self,
        control: &Control<R>,
        who: &Principal,
        team: &str,
        machine: &str,
        id: Uuid,
    ) -> Result<Value> {
        self.goal_run_on(control, who, team, machine, id, Action::ViewThread)
            .await?;
        self.goal_run_json(id).await
    }

    /// A person proposes the next goal. It waits for a decision too.
    pub async fn propose_goal<R: HostRpc>(
        &self,
        control: &Control<R>,
        who: &Principal,
        team: &str,
        machine: &str,
        id: Uuid,
        new: NewGoal,
    ) -> Result<Value> {
        let user = who
            .user_id()
            .ok_or_else(|| Error::Denied("only people propose goals here".into()))?;
        self.goal_run_on(control, who, team, machine, id, Action::CreateThread)
            .await?;
        let mut client = self.inner.pool.get().await?;
        let tx = client.transaction().await?;
        let run = load(&tx, id, true).await?;
        if run.ended() {
            return Err(Error::Conflict(format!("the run is {}", run.state)));
        }
        let left = tokens_left(&tx, run.board).await?;
        let checks = goal_checks(&tx, &new.goal, new.tokens, left).await?;
        let seq = boards::post(
            &tx,
            run.board,
            Author::Person(user),
            "goal",
            &new.goal,
            Some(&checks),
        )
        .await?;
        audit::record(
            &tx,
            Event {
                actor: who,
                action: "goal.propose",
                outcome: Outcome::Ok,
                team: Some(run.team),
                machine: Some(run.machine),
                host: None,
                detail: json!({"goal_run": id, "goal": seq}),
            },
        )
        .await?;
        tx.commit().await?;
        drop(client);
        self.goal_run_json(id).await
    }

    /// A person accepts goal `seq` as the next wave's: in one transaction,
    /// the wave's tokens are reserved under the board's row lock, the
    /// decision is posted and audited, and the goal is pending for the
    /// runner. Only a goal whose checks all passed, and that no decision has
    /// settled, is accepted.
    pub async fn accept_goal<R: HostRpc>(
        &self,
        control: &Control<R>,
        who: &Principal,
        team: &str,
        machine: &str,
        id: Uuid,
        seq: i64,
    ) -> Result<Value> {
        let user = who
            .user_id()
            .ok_or_else(|| Error::Denied("only people accept goals".into()))?;
        self.goal_run_on(control, who, team, machine, id, Action::CreateThread)
            .await?;
        let mut client = self.inner.pool.get().await?;
        let tx = client.transaction().await?;
        let run = load(&tx, id, true).await?;
        if run.state != "waiting" || run.stage != "decide" {
            return Err(Error::Conflict(format!(
                "the run is {} ({}): it is not waiting for a decision",
                run.state, run.stage
            )));
        }
        if run.waves >= run.max_waves {
            return Err(Error::Conflict(format!(
                "the run has had its {} waves",
                run.max_waves
            )));
        }
        let checks = self.undecided_goal(&tx, &run, seq).await?;
        if checks["passed"] != json!(true) {
            return Err(Error::Conflict(format!(
                "goal #{seq} did not pass its checks: {checks}"
            )));
        }
        let tokens = checks["tokens"].as_i64().unwrap_or(0);
        let left = tokens_left(&tx, run.board).await?;
        if tokens > left {
            return Err(Error::Conflict(format!(
                "goal #{seq} asks {tokens} tokens; the board has {left} left"
            )));
        }
        reserve(&tx, run.board, tokens).await?;
        let wave = run.waves + 1;
        let decision = json!({"accepted": seq, "wave": wave, "tokens": tokens});
        let text = format!("Accepted goal #{seq} for wave {wave}, with {tokens} tokens.");
        let posted = boards::post(
            &tx,
            run.board,
            Author::Person(user),
            "decision",
            &text,
            Some(&decision),
        )
        .await?;
        tx.execute(
            "UPDATE goal_runs SET state = 'running', stage = 'wave', waves = $2, pending_goal = $3,
                    pending_tokens = $4, reason = NULL
              WHERE id = $1",
            &[&id, &wave, &seq, &tokens],
        )
        .await?;
        audit::record(
            &tx,
            Event {
                actor: who,
                action: "goal.accept",
                outcome: Outcome::Ok,
                team: Some(run.team),
                machine: Some(run.machine),
                host: None,
                detail: json!({"goal_run": id, "goal": seq, "decision": posted, "wave": wave,
                               "tokens": tokens}),
            },
        )
        .await?;
        tx.commit().await?;
        drop(client);
        self.advance_goal_run(control, id).await?;
        self.goal_run_json(id).await
    }

    /// A person refuses goal `seq`: it is posted as refused and never runs.
    pub async fn refuse_goal<R: HostRpc>(
        &self,
        control: &Control<R>,
        who: &Principal,
        team: &str,
        machine: &str,
        id: Uuid,
        seq: i64,
    ) -> Result<Value> {
        let user = who
            .user_id()
            .ok_or_else(|| Error::Denied("only people refuse goals".into()))?;
        self.goal_run_on(control, who, team, machine, id, Action::CreateThread)
            .await?;
        let mut client = self.inner.pool.get().await?;
        let tx = client.transaction().await?;
        let run = load(&tx, id, true).await?;
        if run.ended() {
            return Err(Error::Conflict(format!("the run is {}", run.state)));
        }
        self.undecided_goal(&tx, &run, seq).await?;
        let text = format!("Refused goal #{seq}.");
        let posted = boards::post(
            &tx,
            run.board,
            Author::Person(user),
            "decision",
            &text,
            Some(&json!({"refused": seq})),
        )
        .await?;
        audit::record(
            &tx,
            Event {
                actor: who,
                action: "goal.refuse",
                outcome: Outcome::Ok,
                team: Some(run.team),
                machine: Some(run.machine),
                host: None,
                detail: json!({"goal_run": id, "goal": seq, "decision": posted}),
            },
        )
        .await?;
        tx.commit().await?;
        drop(client);
        self.goal_run_json(id).await
    }

    /// Stop a run. A working wave or review is cancelled, and the run ends
    /// when it has.
    pub async fn stop_goal_run<R: HostRpc>(
        &self,
        control: &Control<R>,
        who: &Principal,
        team: &str,
        machine: &str,
        id: Uuid,
    ) -> Result<Value> {
        self.goal_run_on(control, who, team, machine, id, Action::CancelThread)
            .await?;
        let mut client = self.inner.pool.get().await?;
        let tx = client.transaction().await?;
        let run = load(&tx, id, true).await?;
        if run.ended() || run.state == "stopping" {
            return Err(Error::Conflict(format!("the run is {}", run.state)));
        }
        let active: Option<Uuid> = tx
            .query_opt(
                "SELECT g.thread_id FROM goal_threads g JOIN threads t ON t.id = g.thread_id
                  WHERE g.goal_run_id = $1 AND t.state = ANY($2) LIMIT 1",
                &[&id, &ACTIVE.as_slice()],
            )
            .await?
            .map(|r| r.get(0));
        if active.is_some() {
            tx.execute(
                "UPDATE goal_runs SET state = 'stopping', reason = 'stopped by a person'
                  WHERE id = $1",
                &[&id],
            )
            .await?;
        } else {
            settle(&tx, &run, "stopped", "stopped by a person").await?;
        }
        audit::record(
            &tx,
            Event {
                actor: who,
                action: "goal_run.stop",
                outcome: Outcome::Ok,
                team: Some(run.team),
                machine: Some(run.machine),
                host: None,
                detail: json!({"goal_run": id}),
            },
        )
        .await?;
        tx.commit().await?;
        drop(client);
        if let Some(thread) = active {
            self.cancel(control, who, thread).await?;
        }
        self.goal_run_json(id).await
    }

    /// Resume a run whose exit check could not run. Its threads act as the
    /// person who started it, so only they resume it.
    pub async fn resume_goal_run<R: HostRpc>(
        &self,
        control: &Control<R>,
        who: &Principal,
        team: &str,
        machine: &str,
        id: Uuid,
    ) -> Result<Value> {
        let started_by = self
            .goal_run_on(control, who, team, machine, id, Action::CreateThread)
            .await?;
        if who.user_id() != Some(started_by) {
            return Err(Error::Denied(
                "only the person who started a goal run resumes it".into(),
            ));
        }
        let mut client = self.inner.pool.get().await?;
        let tx = client.transaction().await?;
        let run = load(&tx, id, true).await?;
        if run.state != "waiting" || run.stage == "decide" {
            return Err(Error::Conflict(
                "only a run whose exit check could not run is resumed".into(),
            ));
        }
        tx.execute(
            "UPDATE goal_runs SET state = 'running', reason = NULL WHERE id = $1",
            &[&id],
        )
        .await?;
        audit::record(
            &tx,
            Event {
                actor: who,
                action: "goal_run.resume",
                outcome: Outcome::Ok,
                team: Some(run.team),
                machine: Some(run.machine),
                host: None,
                detail: json!({"goal_run": id}),
            },
        )
        .await?;
        tx.commit().await?;
        drop(client);
        self.advance_goal_run(control, id).await?;
        self.goal_run_json(id).await
    }

    /// Move every open run on. The control plane calls it on the routines'
    /// tick, beside loops; tests call it themselves.
    pub async fn advance_goal_runs<R: HostRpc>(&self, control: &Control<R>) -> Result<usize> {
        let client = self.inner.pool.get().await?;
        let ids: Vec<Uuid> = client
            .query(
                "SELECT id FROM goal_runs WHERE ended_at IS NULL ORDER BY created_at LIMIT 100",
                &[],
            )
            .await?
            .iter()
            .map(|r| r.get(0))
            .collect();
        drop(client);
        let mut moved = 0;
        for id in ids {
            match self.advance_goal_run(control, id).await {
                Ok(true) => moved += 1,
                Ok(false) => {}
                Err(e) => eprintln!("hearth-control: goal run {id}: {e}"),
            }
        }
        Ok(moved)
    }

    /// Move one run on, if it can move; returns whether it did. A wave starts
    /// only from the goal a person's decision left pending.
    async fn advance_goal_run<R: HostRpc>(&self, control: &Control<R>, id: Uuid) -> Result<bool> {
        let client = self.inner.pool.get().await?;
        let run = load(&*client, id, false).await?;
        if run.ended() || run.stage == "decide" {
            return Ok(false);
        }
        let role = if run.stage == "wave" {
            "wave"
        } else {
            "review"
        };
        let thread = client
            .query_opt(
                "SELECT g.thread_id, t.state FROM goal_threads g JOIN threads t ON t.id = g.thread_id
                  WHERE g.goal_run_id = $1 AND g.wave = $2 AND g.role = $3",
                &[&id, &run.waves, &role],
            )
            .await?
            .map(|r| (r.get::<_, Uuid>(0), r.get::<_, String>(1)));
        drop(client);
        match thread {
            None if run.state == "running" => {
                if run.stage == "wave" {
                    let Some(goal) = run.pending_goal else {
                        return Ok(false);
                    };
                    self.start_wave(control, &run, goal).await
                } else {
                    self.start_review(control, &run).await
                }
            }
            None => {
                if run.state == "stopping" {
                    self.end_stopped(&run).await?;
                    return Ok(true);
                }
                Ok(false)
            }
            Some((_, state)) if ACTIVE.contains(&state.as_str()) => Ok(false),
            Some((thread, _)) if run.stage == "wave" => {
                if run.state == "waiting" {
                    // Its check could not run; a person resumes it.
                    return Ok(false);
                }
                self.check_wave(control, &run, thread).await
            }
            Some(_) => self.review_ended(&run).await,
        }
    }

    async fn end_stopped(&self, run: &Run) -> Result<()> {
        let mut client = self.inner.pool.get().await?;
        let tx = client.transaction().await?;
        let run = load(&tx, run.id, true).await?;
        if !run.ended() {
            settle(&tx, &run, "stopped", "stopped by a person").await?;
        }
        tx.commit().await?;
        Ok(())
    }

    /// The machine and team names a run's threads are started on.
    async fn run_place(&self, run: &Run) -> Result<Option<(String, String, String, String)>> {
        let client = self.inner.pool.get().await?;
        Ok(client
            .query_opt(
                "SELECT t.slug, m.name, b.name, b.workdir
                   FROM teams t, machines m, boards b
                  WHERE t.id = $1 AND m.id = $2 AND b.id = $3",
                &[&run.team, &run.machine, &run.board],
            )
            .await?
            .map(|r| (r.get(0), r.get(1), r.get(2), r.get(3))))
    }

    /// Start the wave a person accepted `goal` for, with the tokens reserved
    /// for it.
    async fn start_wave<R: HostRpc>(
        &self,
        control: &Control<R>,
        run: &Run,
        goal: i64,
    ) -> Result<bool> {
        let Some((team, machine, name, workdir)) = self.run_place(run).await? else {
            return self.fail_run(run, "the run's machine was deleted").await;
        };
        let client = self.inner.pool.get().await?;
        let text: String = client
            .query_one(
                "SELECT text FROM board_posts WHERE board_id = $1 AND seq = $2 AND kind = 'goal'",
                &[&run.board, &goal],
            )
            .await?
            .get(0);
        drop(client);
        let wave = run.waves;
        let new = NewThread {
            message: text,
            title: Some(format!("{name} · wave {wave}")),
            model: run.model.clone(),
            token_budget: run.pending_tokens,
            mode: Some(run.mode.clone()),
            workdir: Some(workdir.clone()),
            verify: run.verify.clone(),
            id: None,
            turn_id: None,
        };
        let origin = Origin {
            goal: Some(GoalThread {
                run: run.id,
                wave,
                role: Role::Wave,
                goal_seq: Some(goal),
            }),
            preamble: Some(wave_preamble(run, &name, &workdir, wave)),
            ..Origin::default()
        };
        self.start_run_thread(control, run, (&team, &machine), new, origin, "wave")
            .await
    }

    /// Start the review after the current wave, with the tokens reserved
    /// for it. It runs in `ask` mode: it is there to read and propose.
    async fn start_review<R: HostRpc>(&self, control: &Control<R>, run: &Run) -> Result<bool> {
        let Some((team, machine, name, workdir)) = self.run_place(run).await? else {
            return self.fail_run(run, "the run's machine was deleted").await;
        };
        let wave = run.waves;
        let new = NewThread {
            message: format!(
                "Wave {wave} of at most {} has ended, and its report is on the board. Read the \
                 board, then propose the next goal with propose_goal.",
                run.max_waves
            ),
            title: Some(format!("{name} · review of wave {wave}")),
            model: run.model.clone(),
            token_budget: run.pending_tokens,
            mode: Some("ask".into()),
            workdir: Some(workdir),
            verify: None,
            id: None,
            turn_id: None,
        };
        let origin = Origin {
            goal: Some(GoalThread {
                run: run.id,
                wave,
                role: Role::Review,
                goal_seq: None,
            }),
            preamble: Some(review_preamble(run, &name, wave)),
            ..Origin::default()
        };
        self.start_run_thread(control, run, (&team, &machine), new, origin, "review")
            .await
    }

    /// Create a run's thread as its starter, then clear what was pending for
    /// it. Another runner may have created it first: the unique
    /// `(run, wave, role)` refuses the second.
    async fn start_run_thread<R: HostRpc>(
        &self,
        control: &Control<R>,
        run: &Run,
        (team, machine): (&str, &str),
        new: NewThread,
        origin: Origin,
        role: &str,
    ) -> Result<bool> {
        let created = self
            .create_from_provider(control, &run.starter(), team, machine, new, origin, None)
            .await;
        let started = match created {
            Ok(_) => true,
            Err(Error::Conflict(why)) => {
                let client = self.inner.pool.get().await?;
                let exists = client
                    .query_opt(
                        "SELECT 1 FROM goal_threads WHERE goal_run_id = $1 AND wave = $2 AND role = $3",
                        &[&run.id, &run.waves, &role],
                    )
                    .await?
                    .is_some();
                if !exists {
                    return Err(Error::Conflict(why));
                }
                false
            }
            Err(e @ (Error::Denied(_) | Error::NotFound(_) | Error::Invalid(_))) => {
                return self
                    .fail_run(run, &format!("its {role} could not start: {e}"))
                    .await;
            }
            Err(e) => return Err(e),
        };
        let client = self.inner.pool.get().await?;
        client
            .execute(
                "UPDATE goal_runs SET pending_goal = NULL, pending_tokens = NULL
                  WHERE id = $1 AND waves = $2 AND stage = $3",
                &[&run.id, &run.waves, &role],
            )
            .await?;
        Ok(started)
    }

    async fn fail_run(&self, run: &Run, reason: &str) -> Result<bool> {
        let mut client = self.inner.pool.get().await?;
        let tx = client.transaction().await?;
        let run = load(&tx, run.id, true).await?;
        if !run.ended() {
            settle(&tx, &run, "failed", reason).await?;
        }
        tx.commit().await?;
        Ok(true)
    }

    /// The current wave's thread has ended: run the exit check, post the
    /// wave's report, then end the run or reserve the review's tokens and
    /// start the review.
    async fn check_wave<R: HostRpc>(
        &self,
        control: &Control<R>,
        run: &Run,
        thread: Uuid,
    ) -> Result<bool> {
        let client = self.inner.pool.get().await?;
        let claimed = client
            .execute(
                &format!(
                    "UPDATE goal_runs SET checking_until = clock_timestamp() + interval '{CHECKING_SECS} seconds'
                      WHERE id = $1 AND ended_at IS NULL AND stage = 'wave'
                        AND (checking_until IS NULL OR checking_until < clock_timestamp())"
                ),
                &[&run.id],
            )
            .await?;
        drop(client);
        if claimed == 0 {
            return Ok(false);
        }
        let t = self.thread(thread).await?;
        let checked = self.check(&t, &run.exit).await;
        let mut client = self.inner.pool.get().await?;
        let tx = client.transaction().await?;
        let run = load(&tx, run.id, true).await?;
        let checked = match checked {
            Ok(checked) => checked,
            Err(e) => {
                tx.execute(
                    "UPDATE goal_runs SET checking_until = NULL WHERE id = $1",
                    &[&run.id],
                )
                .await?;
                tx.commit().await?;
                return Err(e);
            }
        };
        match checked {
            Checked::Unreachable(why) => {
                let reason = format!("the exit check could not run: {why}");
                if run.state == "stopping" {
                    settle(&tx, &run, "stopped", "stopped by a person").await?;
                } else {
                    tx.execute(
                        "UPDATE goal_runs SET state = 'waiting', reason = $2, checking_until = NULL
                          WHERE id = $1",
                        &[&run.id, &cut_end(&reason, 2000)],
                    )
                    .await?;
                }
            }
            Checked::Ran {
                status,
                output,
                digest,
            } => {
                let report = self
                    .post_report(&tx, &run, &t, status, &output, &digest)
                    .await;
                if let Err(e) = report {
                    settle(
                        &tx,
                        &run,
                        "failed",
                        &format!("its report could not be posted: {e}"),
                    )
                    .await?;
                    tx.commit().await?;
                    return Ok(true);
                }
                let left = tokens_left(&tx, run.board).await?;
                if status == Some(0) {
                    settle(
                        &tx,
                        &run,
                        "passed",
                        &format!("`{}` passed after wave {}", run.exit, run.waves),
                    )
                    .await?;
                } else if run.state == "stopping" {
                    settle(&tx, &run, "stopped", "stopped by a person").await?;
                } else if run.waves >= run.max_waves {
                    settle(
                        &tx,
                        &run,
                        "exhausted",
                        &format!("{} waves, the cap", run.waves),
                    )
                    .await?;
                } else if left <= 0 {
                    settle(
                        &tx,
                        &run,
                        "exhausted",
                        "the board's tokens are all reserved",
                    )
                    .await?;
                } else {
                    let tokens = run.review_tokens.min(left);
                    reserve(&tx, run.board, tokens).await?;
                    tx.execute(
                        "UPDATE goal_runs SET stage = 'review', pending_tokens = $2,
                                checking_until = NULL
                          WHERE id = $1",
                        &[&run.id, &tokens],
                    )
                    .await?;
                }
            }
        }
        tx.commit().await?;
        // As a loop starts its next iteration in the tick that records the
        // last, the review starts in the tick that posts the report.
        let run = load(&*client, run.id, false).await?;
        drop(client);
        if run.state == "running" && run.stage == "review" {
            self.start_review(control, &run).await?;
        }
        Ok(true)
    }

    /// The wave's report: how its thread ended and what the check said.
    async fn post_report(
        &self,
        tx: &impl GenericClient,
        run: &Run,
        t: &Thread,
        status: Option<i32>,
        output: &str,
        digest: &str,
    ) -> Result<i64> {
        let said = status.map_or_else(|| "did not finish".to_owned(), |s| format!("exited {s}"));
        let head = format!(
            "Wave {} ended {}, using {} tokens. `{}` {said}.",
            run.waves, t.state, t.tokens_used, run.exit
        );
        // The end of the output, as much as fits a post.
        let room = boards::MAX_POST_CHARS.saturating_sub(head.chars().count() + 12);
        let text = format!("{head}\n----\n{}", cut_end(output.trim_end(), room));
        let checks = json!({"report": run.waves, "exit_status": status, "outcome": t.state,
                            "tokens": t.tokens_used, "digest": digest});
        boards::post(
            tx,
            run.board,
            Author::System,
            "report",
            &text,
            Some(&checks),
        )
        .await
    }

    /// The review has ended: the run waits for a person's decision.
    async fn review_ended(&self, run: &Run) -> Result<bool> {
        let mut client = self.inner.pool.get().await?;
        let tx = client.transaction().await?;
        let run = load(&tx, run.id, true).await?;
        if run.ended() || run.stage != "review" {
            return Ok(false);
        }
        if run.state == "stopping" {
            settle(&tx, &run, "stopped", "stopped by a person").await?;
        } else {
            tx.execute(
                "UPDATE goal_runs SET state = 'waiting', stage = 'decide', pending_tokens = NULL,
                        reason = 'waiting for a person to decide on the next goal'
                  WHERE id = $1",
                &[&run.id],
            )
            .await?;
        }
        tx.commit().await?;
        Ok(true)
    }

    /// Goal `seq` of the run's board, when no decision has settled it: its
    /// checks.
    async fn undecided_goal(&self, tx: &impl GenericClient, run: &Run, seq: i64) -> Result<Value> {
        let row = tx
            .query_opt(
                "SELECT checks FROM board_posts WHERE board_id = $1 AND seq = $2 AND kind = 'goal'",
                &[&run.board, &seq],
            )
            .await?
            .ok_or_else(|| Error::NotFound(format!("no goal #{seq} on this run's board")))?;
        let decided = tx
            .query_opt(
                "SELECT 1 FROM board_posts WHERE board_id = $1 AND kind = 'decision'
                    AND (checks->>'accepted' = $2 OR checks->>'refused' = $2)",
                &[&run.board, &seq.to_string()],
            )
            .await?
            .is_some();
        if decided {
            return Err(Error::Conflict(format!("goal #{seq} was already decided")));
        }
        Ok(row.get::<_, Option<Value>>(0).unwrap_or(Value::Null))
    }

    /// The run, when it is on this machine and `who` may act there: who
    /// started it.
    async fn goal_run_on<R: HostRpc>(
        &self,
        control: &Control<R>,
        who: &Principal,
        team: &str,
        machine: &str,
        id: Uuid,
        action: Action,
    ) -> Result<Uuid> {
        let (machine, _, _) = control.machine_for(who, team, machine, action).await?;
        let client = self.inner.pool.get().await?;
        client
            .query_opt(
                "SELECT started_by FROM goal_runs WHERE id = $1 AND machine_id = $2",
                &[&id, &machine.id],
            )
            .await?
            .map(|r| r.get(0))
            .ok_or_else(|| Error::NotFound(format!("no goal run {id} on this machine")))
    }

    async fn goal_run_json(&self, id: Uuid) -> Result<Value> {
        let client = self.inner.pool.get().await?;
        let row = client
            .query_one(
                "SELECT r.id, r.board_id, r.exit, r.verify, r.max_waves, r.waves, r.review,
                        r.review_tokens, r.mode, r.model, r.state, r.stage, r.pending_goal, r.reason,
                        extract(epoch FROM r.created_at)::bigint,
                        extract(epoch FROM r.ended_at)::bigint,
                        coalesce(u.display_name, u.email), r.started_by
                   FROM goal_runs r JOIN users u ON u.id = r.started_by WHERE r.id = $1",
                &[&id],
            )
            .await?;
        let threads: Vec<Value> = client
            .query(
                "SELECT g.thread_id, g.wave, g.role, g.goal_seq, t.state, t.tokens_used
                   FROM goal_threads g JOIN threads t ON t.id = g.thread_id
                  WHERE g.goal_run_id = $1 ORDER BY g.wave, g.role DESC",
                &[&id],
            )
            .await?
            .iter()
            .map(|r| {
                json!({"thread": r.get::<_, Uuid>(0), "wave": r.get::<_, i32>(1),
                       "role": r.get::<_, String>(2), "goal": r.get::<_, Option<i64>>(3),
                       "state": r.get::<_, String>(4), "tokens_used": r.get::<_, i64>(5)})
            })
            .collect();
        let board: Uuid = row.get(1);
        drop(client);
        Ok(json!({
            "id": row.get::<_, Uuid>(0),
            "board": self.board_json(board, true).await?,
            "exit": row.get::<_, String>(2),
            "verify": row.get::<_, Option<String>>(3),
            "max_waves": row.get::<_, i32>(4),
            "waves": row.get::<_, i32>(5),
            "review": row.get::<_, String>(6),
            "review_tokens": row.get::<_, i64>(7),
            "mode": row.get::<_, String>(8),
            "model": row.get::<_, Option<String>>(9),
            "state": row.get::<_, String>(10),
            "stage": row.get::<_, String>(11),
            "pending_goal": row.get::<_, Option<i64>>(12),
            "reason": row.get::<_, Option<String>>(13),
            "created_at_unix": row.get::<_, i64>(14),
            "ended_at_unix": row.get::<_, Option<i64>>(15),
            "started_by": row.get::<_, Option<String>>(16),
            "started_by_id": row.get::<_, Uuid>(17),
            "threads": threads,
        }))
    }

    /// A run thread's board tools ([`tools::goal_specs`]).
    pub(super) async fn goal_tool(
        &self,
        thread: &Thread,
        tool: &str,
        arguments: &Value,
    ) -> Result<tools::Outcome> {
        let Some(run_id) = thread.goal_run_id else {
            return Ok(tools::Outcome::error(format!(
                "{tool} is for a goal run's threads"
            )));
        };
        let mut client = self.inner.pool.get().await?;
        let run = load(&*client, run_id, false).await?;
        match tool {
            "board_read" => {
                let after = arguments.get("after").and_then(Value::as_i64).unwrap_or(0);
                let posts = boards::posts(&*client, run.board, after).await?;
                if posts.is_empty() {
                    return Ok(tools::Outcome::ok(format!("No posts after #{after}.")));
                }
                let lines: Vec<String> = posts.iter().map(post_line).collect();
                Ok(tools::Outcome::ok(tools::cut(
                    &lines.join("\n\n"),
                    tools::RESULT_CHARS,
                )))
            }
            "board_post" => {
                let text = arguments.get("text").and_then(Value::as_str).unwrap_or("");
                let tx = client.transaction().await?;
                let posted = boards::post(
                    &tx,
                    run.board,
                    Author::Thread(thread.id),
                    "note",
                    text,
                    None,
                )
                .await;
                Ok(match posted {
                    Ok(seq) => {
                        tx.commit().await?;
                        tools::Outcome::ok(format!("Posted note #{seq}."))
                    }
                    Err(e) => tools::Outcome::error(e.to_string()),
                })
            }
            "propose_goal" => {
                if thread.goal_role.as_deref() != Some("review") {
                    return Ok(tools::Outcome::error("only a review proposes goals"));
                }
                let goal = arguments.get("goal").and_then(Value::as_str).unwrap_or("");
                let tokens = arguments.get("tokens").and_then(Value::as_i64).unwrap_or(0);
                let tx = client.transaction().await?;
                let left = tokens_left(&tx, run.board).await?;
                let checks = goal_checks(&tx, goal, tokens, left).await?;
                let posted = boards::post(
                    &tx,
                    run.board,
                    Author::Thread(thread.id),
                    "goal",
                    goal,
                    Some(&checks),
                )
                .await;
                Ok(match posted {
                    Ok(seq) => {
                        tx.commit().await?;
                        let verdict = if checks["passed"] == json!(true) {
                            "Its checks passed.".to_owned()
                        } else {
                            format!("Its checks did not pass: {}.", failed(&checks))
                        };
                        tools::Outcome::ok(format!(
                            "Posted goal #{seq}. {verdict} A person decides whether it runs; \
                             proposing starts nothing."
                        ))
                    }
                    Err(e) => tools::Outcome::error(e.to_string()),
                })
            }
            other => Ok(tools::Outcome::error(format!("no tool {other}"))),
        }
    }
}

/// The checks a goal failed, in words.
fn failed(checks: &Value) -> String {
    ["lint", "budget", "data"]
        .iter()
        .filter_map(|k| checks[*k].as_str().map(|why| format!("{k}: {why}")))
        .collect::<Vec<_>>()
        .join("; ")
}

/// One post as the board tools show it.
fn post_line(p: &Value) -> String {
    let author = match p["author"]["kind"].as_str() {
        Some("user") => p["author"]["user"]
            .as_str()
            .unwrap_or("a person")
            .to_owned(),
        Some("thread") => "a thread".to_owned(),
        _ => "Hearth".to_owned(),
    };
    let mut line = format!(
        "#{} {} by {author}: {}",
        p["seq"],
        p["kind"].as_str().unwrap_or(""),
        p["text"].as_str().unwrap_or("")
    );
    if p["kind"] == "goal" {
        let checks = &p["checks"];
        if checks["passed"] == json!(true) {
            line.push_str(&format!(" [checks passed, {} tokens]", checks["tokens"]));
        } else {
            line.push_str(&format!(" [checks failed: {}]", failed(checks)));
        }
    }
    line
}

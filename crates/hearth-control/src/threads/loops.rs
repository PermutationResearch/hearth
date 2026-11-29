//! Loops (docs/plans/loops.md, phase 1): one prompt, a fresh thread each
//! time, until a command on the machine passes.
//!
//! - An iteration is an ordinary thread, started as the loop's starter, with
//!   no memory: what earlier iterations did is in the workdir. It knows its
//!   loop and number (`threads.loop_id`, `loop_iteration`), and a unique
//!   index on the two means no iteration starts twice.
//! - When an iteration's thread has ended, a runner runs the loop's `exit`
//!   command on the machine and records the iteration (`loop_iterations`).
//!   Only that command ends a loop as `passed`: the model saying it is done
//!   does not.
//! - The loop then stops for the first reason that holds: `exit` passed, a
//!   person paused or stopped it, the iteration cap or the token budget is
//!   reached, or `no_progress_after` iterations in a row left the workdir as
//!   it was. Otherwise the next iteration starts, unless the starter's
//!   monthly budget is spent: then the loop pauses until they resume it.
//! - Everything the runner decides is read back from the database, so a
//!   runner that stops part-way leaves nothing another cannot finish.

use std::time::Duration;

use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::watch;
use uuid::Uuid;

use super::unattended::{self, Budget};
use super::{
    NewThread, Origin, Reach, Thread, Threads, VERIFY_TIMEOUT, check_message, check_mode,
    check_verify, check_workdir,
};
use crate::audit::{self, Event, Outcome};
use crate::authz::Action;
use crate::db::GenericClient;
use crate::hostrpc::HostRpc;
use crate::principal::Principal;
use crate::service::Control;
use crate::sshexec::group_script;
use crate::{Error, Result};

/// How much of the exit check's output an iteration keeps, and the next
/// one is shown: the end, where test runners put their summary.
pub const OUTPUT_KEEP: usize = 2000;
/// Iterations in a row that may leave the workdir unchanged, by default.
pub const DEFAULT_NO_PROGRESS_AFTER: i32 = 3;
/// How long a runner holds a loop while it checks an iteration: longer than
/// the check (`VERIFY_TIMEOUT`) and the state digest together.
const CHECKING_SECS: i64 = 900;
/// A thread in these states still works; any other state has ended.
const ACTIVE: [&str; 2] = ["running", "waiting_approval"];
/// Hash the full inventory on the guest, so the SSH output cap cannot hide
/// changes after the captured prefix. Fail if any inventory command fails.
const STATE_SCRIPT: &str = r#"bash -o pipefail -c '
set -e
{
    if git rev-parse --is-inside-work-tree >/dev/null 2>&1; then
        git rev-parse HEAD
        git status --porcelain=v1 --untracked-files=all
        git diff HEAD --binary | sha256sum
        git ls-files -z --others --exclude-standard | xargs -0 -r sha256sum
    else
        find . -type f -print0 | sort -z | xargs -0 -r sha256sum
    fi
} | sha256sum
'"#;
const STATE_TIMEOUT: Duration = Duration::from_secs(120);

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NewLoop {
    pub prompt: String,
    pub exit: String,
    #[serde(default)]
    pub verify: Option<String>,
    pub max_iterations: i32,
    pub token_budget: i64,
    #[serde(default)]
    pub no_progress_after: Option<i32>,
    #[serde(default)]
    pub carry_exit_output: Option<bool>,
    #[serde(default)]
    pub mode: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub workdir: Option<String>,
}

/// A loop as stored.
struct Stored {
    id: Uuid,
    team: Uuid,
    machine: Uuid,
    started_by: Uuid,
    workdir: String,
    prompt: String,
    exit: String,
    verify: Option<String>,
    max_iterations: i32,
    token_budget: i64,
    no_progress_after: i32,
    carry_exit_output: bool,
    mode: String,
    model: Option<String>,
    state: String,
}

const STORED: &str = "id, team_id, machine_id, started_by, workdir, prompt, exit, verify, \
    max_iterations, token_budget, no_progress_after, carry_exit_output, mode, model, state";

impl Stored {
    fn from_row(r: &tokio_postgres::Row) -> Self {
        Self {
            id: r.get(0),
            team: r.get(1),
            machine: r.get(2),
            started_by: r.get(3),
            workdir: r.get(4),
            prompt: r.get(5),
            exit: r.get(6),
            verify: r.get(7),
            max_iterations: r.get(8),
            token_budget: r.get(9),
            no_progress_after: r.get(10),
            carry_exit_output: r.get(11),
            mode: r.get(12),
            model: r.get(13),
            state: r.get(14),
        }
    }

    fn starter(&self) -> Principal {
        Principal::User {
            id: self.started_by,
            instance_admin: false,
            via: crate::principal::Via::Internal,
        }
    }
}

/// An iteration as recorded.
struct Recorded {
    number: i32,
    exit_status: Option<i32>,
    output: String,
}

/// What the exit check came to.
pub(super) enum Checked {
    Ran {
        status: Option<i32>,
        output: String,
        digest: String,
    },
    /// It could not run: the machine could not be reached, or the starter
    /// lost access. Not a failure of the work.
    Unreachable(String),
}

async fn load(client: &impl GenericClient, id: Uuid, lock: bool) -> Result<Stored> {
    let lock = if lock { " FOR UPDATE" } else { "" };
    client
        .query_opt(
            &format!("SELECT {STORED} FROM loops WHERE id = $1{lock}"),
            &[&id],
        )
        .await?
        .map(|r| Stored::from_row(&r))
        .ok_or_else(|| Error::NotFound(format!("no loop {id}")))
}

/// The tokens all of a loop's iterations have used.
async fn tokens_used(client: &impl GenericClient, id: Uuid) -> Result<i64> {
    Ok(client
        .query_one(
            "SELECT coalesce(sum(tokens_used), 0)::bigint FROM threads WHERE loop_id = $1",
            &[&id],
        )
        .await?
        .get(0))
}

async fn last_recorded(client: &impl GenericClient, id: Uuid) -> Result<Option<Recorded>> {
    Ok(client
        .query_opt(
            "SELECT number, exit_status, output FROM loop_iterations
              WHERE loop_id = $1 ORDER BY number DESC LIMIT 1",
            &[&id],
        )
        .await?
        .map(|r| Recorded {
            number: r.get(0),
            exit_status: r.get(1),
            output: r.get(2),
        }))
}

/// Move a loop to `state`, ending it when that state is final, and audit
/// the move.
async fn settle(
    client: &impl GenericClient,
    l: &Stored,
    who: &Principal,
    state: &str,
    reason: Option<&str>,
) -> Result<()> {
    let reason = reason.map(|r| cut_end(r, 2000));
    client
        .execute(
            "UPDATE loops SET state = $2, reason = $3, checking_until = NULL,
                    ended_at = CASE WHEN $2 IN ('passed', 'exhausted', 'stalled', 'stopped', 'failed')
                                    THEN clock_timestamp() END
              WHERE id = $1",
            &[&l.id, &state, &reason],
        )
        .await?;
    audit::record(
        client,
        Event {
            actor: who,
            action: if is_final(state) {
                "loop.end"
            } else {
                "loop.move"
            },
            outcome: Outcome::Ok,
            team: Some(l.team),
            machine: Some(l.machine),
            host: None,
            detail: json!({"loop": l.id, "state": state, "reason": reason}),
        },
    )
    .await
}

fn is_final(state: &str) -> bool {
    matches!(
        state,
        "passed" | "exhausted" | "stalled" | "stopped" | "failed"
    )
}

/// The last `max` characters of `text`.
pub(super) fn cut_end(text: &str, max: usize) -> String {
    let n = text.chars().count();
    if n <= max {
        text.to_owned()
    } else {
        text.chars().skip(n - max).collect()
    }
}

impl Threads {
    /// Start a loop on a machine: its first iteration starts at once.
    pub async fn start_loop<R: HostRpc>(
        &self,
        control: &Control<R>,
        who: &Principal,
        team: &str,
        machine: &str,
        new: NewLoop,
    ) -> Result<Value> {
        let user = who
            .user_id()
            .ok_or_else(|| Error::Denied("only people start loops".into()))?;
        let (machine, _, _) = control
            .machine_for(who, team, machine, Action::CreateThread)
            .await?;
        check_message(&new.prompt)?;
        if new.prompt.chars().count() > 20_000 {
            return Err(Error::Invalid(
                "a loop's prompt has at most 20,000 characters".into(),
            ));
        }
        if new.exit.trim().is_empty() || new.exit.len() > 4096 {
            return Err(Error::Invalid(
                "exit is a command of 1 to 4096 bytes".into(),
            ));
        }
        let verify = new.verify.filter(|v| !v.is_empty());
        check_verify(verify.as_deref())?;
        if !(1..=100).contains(&new.max_iterations) {
            return Err(Error::Invalid("max_iterations is 1 to 100".into()));
        }
        if new.token_budget <= 0 {
            return Err(Error::Invalid("token_budget must be positive".into()));
        }
        let no_progress_after = new.no_progress_after.unwrap_or(DEFAULT_NO_PROGRESS_AFTER);
        if !(1..=100).contains(&no_progress_after) {
            return Err(Error::Invalid("no_progress_after is 1 to 100".into()));
        }
        let mode = who
            .mode_for_token(new.mode)?
            .unwrap_or_else(|| "auto".into());
        check_mode(&mode)?;
        if mode == "auto" {
            who.require_recent_sign_in("Auto mode on a loop")?;
        }
        if let Some(name) = &new.model
            && self.inner.models.get(name).is_none()
        {
            return Err(Error::Invalid(format!("no model named {name}")));
        }
        let workdir = new.workdir.unwrap_or_else(|| "~".into());
        check_workdir(&workdir)?;
        let id = Uuid::new_v4();
        let mut client = self.inner.pool.get().await?;
        let tx = client.transaction().await?;
        tx.execute(
            "INSERT INTO loops (id, team_id, machine_id, started_by, workdir, prompt, exit, verify,
                                max_iterations, token_budget, no_progress_after, carry_exit_output,
                                mode, model)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14)",
            &[
                &id,
                &machine.team_id,
                &machine.id,
                &user,
                &workdir,
                &new.prompt,
                &new.exit,
                &verify,
                &new.max_iterations,
                &new.token_budget,
                &no_progress_after,
                &new.carry_exit_output.unwrap_or(true),
                &mode,
                &new.model,
            ],
        )
        .await?;
        audit::record(
            &tx,
            Event {
                actor: who,
                action: "loop.start",
                outcome: Outcome::Ok,
                team: Some(machine.team_id),
                machine: Some(machine.id),
                host: None,
                detail: json!({"loop": id, "max_iterations": new.max_iterations,
                               "token_budget": new.token_budget}),
            },
        )
        .await?;
        tx.commit().await?;
        drop(client);
        self.advance_loop(control, id).await?;
        self.loop_json(id).await
    }

    /// The machine's loops, newest first, without their iterations.
    pub async fn loops<R: HostRpc>(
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
                "SELECT id FROM loops WHERE machine_id = $1 ORDER BY created_at DESC LIMIT 100",
                &[&machine.id],
            )
            .await?
            .iter()
            .map(|r| r.get(0))
            .collect();
        drop(client);
        let mut loops = Vec::new();
        for id in ids {
            let mut l = self.loop_json(id).await?;
            l.as_object_mut().unwrap().remove("iterations");
            loops.push(l);
        }
        Ok(loops)
    }

    /// One loop with its iterations, for those who may view the machine.
    pub async fn get_loop<R: HostRpc>(
        &self,
        control: &Control<R>,
        who: &Principal,
        team: &str,
        machine: &str,
        id: Uuid,
    ) -> Result<Value> {
        self.loop_on(control, who, team, machine, id, Action::ViewThread)
            .await?;
        self.loop_json(id).await
    }

    /// Pause a loop: its running iteration goes on, and no next one starts
    /// until it is resumed.
    pub async fn pause_loop<R: HostRpc>(
        &self,
        control: &Control<R>,
        who: &Principal,
        team: &str,
        machine: &str,
        id: Uuid,
    ) -> Result<Value> {
        self.loop_on(control, who, team, machine, id, Action::CancelThread)
            .await?;
        self.move_loop(who, id, &["running"], "paused", "paused by a person")
            .await?;
        self.loop_json(id).await
    }

    /// Resume a paused loop. Its iterations act as the person who started
    /// it, so only that person resumes it.
    pub async fn resume_loop<R: HostRpc>(
        &self,
        control: &Control<R>,
        who: &Principal,
        team: &str,
        machine: &str,
        id: Uuid,
    ) -> Result<Value> {
        let started_by = self
            .loop_on(control, who, team, machine, id, Action::CreateThread)
            .await?;
        if who.user_id() != Some(started_by) {
            return Err(Error::Denied(
                "only the person who started a loop resumes it".into(),
            ));
        }
        self.move_loop(who, id, &["paused"], "running", "resumed")
            .await?;
        self.advance_loop(control, id).await?;
        self.loop_json(id).await
    }

    /// Stop a loop, cancelling its running iteration.
    pub async fn stop_loop<R: HostRpc>(
        &self,
        control: &Control<R>,
        who: &Principal,
        team: &str,
        machine: &str,
        id: Uuid,
    ) -> Result<Value> {
        self.loop_on(control, who, team, machine, id, Action::CancelThread)
            .await?;
        self.move_loop(
            who,
            id,
            &["running", "paused"],
            "stopping",
            "stopped by a person",
        )
        .await?;
        let client = self.inner.pool.get().await?;
        let active = client
            .query_opt(
                "SELECT id FROM threads WHERE loop_id = $1 AND state = ANY($2)
                  ORDER BY loop_iteration DESC LIMIT 1",
                &[&id, &ACTIVE.as_slice()],
            )
            .await?
            .map(|r| r.get::<_, Uuid>(0));
        drop(client);
        if let Some(thread) = active {
            self.cancel(control, who, thread).await?;
        }
        self.loop_json(id).await
    }

    /// Move every open loop on: record iterations whose thread ended, then
    /// end the loop or start its next iteration. Returns how many loops
    /// moved. The control plane calls it on the routines' tick; tests call it
    /// themselves.
    pub async fn advance_loops<R: HostRpc>(&self, control: &Control<R>) -> Result<usize> {
        let client = self.inner.pool.get().await?;
        let ids: Vec<Uuid> = client
            .query(
                "SELECT id FROM loops WHERE ended_at IS NULL ORDER BY created_at LIMIT 100",
                &[],
            )
            .await?
            .iter()
            .map(|r| r.get(0))
            .collect();
        drop(client);
        let mut moved = 0;
        for id in ids {
            match self.advance_loop(control, id).await {
                Ok(true) => moved += 1,
                Ok(false) => {}
                Err(e) => eprintln!("hearth-control: loop {id}: {e}"),
            }
        }
        Ok(moved)
    }

    /// Move one loop on, if it can move; returns whether it did.
    async fn advance_loop<R: HostRpc>(&self, control: &Control<R>, id: Uuid) -> Result<bool> {
        let client = self.inner.pool.get().await?;
        let l = load(&*client, id, false).await?;
        if is_final(&l.state) {
            return Ok(false);
        }
        let current = client
            .query_opt(
                "SELECT id, loop_iteration, state FROM threads
                  WHERE loop_id = $1 ORDER BY loop_iteration DESC LIMIT 1",
                &[&id],
            )
            .await?
            .map(|r| {
                (
                    r.get::<_, Uuid>(0),
                    r.get::<_, i32>(1),
                    r.get::<_, String>(2),
                )
            });
        let recorded = last_recorded(&*client, id).await?.map_or(0, |r| r.number);
        drop(client);
        match current {
            Some((thread, number, state)) if number > recorded => {
                if ACTIVE.contains(&state.as_str()) {
                    return Ok(false);
                }
                self.check_iteration(control, &l, thread, number).await
            }
            _ => self.move_on(control, id).await,
        }
    }

    /// Run the exit check for iteration `number`, whose thread has ended,
    /// record it, and decide what comes next.
    async fn check_iteration<R: HostRpc>(
        &self,
        control: &Control<R>,
        l: &Stored,
        thread: Uuid,
        number: i32,
    ) -> Result<bool> {
        let client = self.inner.pool.get().await?;
        let claimed = client
            .execute(
                &format!(
                    "UPDATE loops SET checking_until = clock_timestamp() + interval '{CHECKING_SECS} seconds'
                      WHERE id = $1 AND ended_at IS NULL
                        AND (checking_until IS NULL OR checking_until < clock_timestamp())"
                ),
                &[&l.id],
            )
            .await?;
        drop(client);
        if claimed == 0 {
            return Ok(false);
        }
        let t = self.thread(thread).await?;
        let checked = match self.check(&t, &l.exit).await {
            Ok(checked) => checked,
            Err(e) => {
                let client = self.inner.pool.get().await?;
                client
                    .execute(
                        "UPDATE loops SET checking_until = NULL WHERE id = $1",
                        &[&l.id],
                    )
                    .await?;
                return Err(e);
            }
        };
        let mut client = self.inner.pool.get().await?;
        let tx = client.transaction().await?;
        let l = load(&tx, l.id, true).await?;
        match checked {
            Checked::Unreachable(why) => {
                let reason = format!("the exit check could not run: {why}");
                let state = if l.state == "stopping" {
                    "stopped"
                } else {
                    "paused"
                };
                if l.state != state {
                    settle(&tx, &l, &Principal::System, state, Some(&reason)).await?;
                } else {
                    tx.execute(
                        "UPDATE loops SET checking_until = NULL WHERE id = $1",
                        &[&l.id],
                    )
                    .await?;
                }
                tx.commit().await?;
                return Ok(true);
            }
            Checked::Ran {
                status,
                output,
                digest,
            } => {
                tx.execute(
                    "INSERT INTO loop_iterations (loop_id, number, thread_id, outcome, exit_status,
                                                  output, tokens, digest, started_at)
                     SELECT $1, $2, t.id, t.state, $4, $5, t.tokens_used, $6, t.created_at
                       FROM threads t WHERE t.id = $3",
                    &[&l.id, &number, &thread, &status, &output, &digest],
                )
                .await?;
                tx.execute(
                    "UPDATE loops SET checking_until = NULL WHERE id = $1",
                    &[&l.id],
                )
                .await?;
            }
        }
        tx.commit().await?;
        drop(client);
        self.move_on(control, l.id).await?;
        Ok(true)
    }

    /// With no iteration waiting for its check: end the loop for the first
    /// reason that holds, or start its next iteration.
    async fn move_on<R: HostRpc>(&self, control: &Control<R>, id: Uuid) -> Result<bool> {
        let mut client = self.inner.pool.get().await?;
        let tx = client.transaction().await?;
        let l = load(&tx, id, true).await?;
        let last = last_recorded(&tx, id).await?;
        let done = last.as_ref().map_or(0, |r| r.number);
        let used = tokens_used(&tx, id).await?;
        let ending = if last.as_ref().is_some_and(|r| r.exit_status == Some(0)) {
            Some((
                "passed",
                format!("`{}` passed after {done} iteration(s)", l.exit),
            ))
        } else if l.state == "stopping" {
            Some(("stopped", "stopped by a person".to_owned()))
        } else if l.state == "paused" {
            None
        } else if done >= l.max_iterations {
            Some(("exhausted", format!("{done} iterations, the cap")))
        } else if used >= l.token_budget {
            Some((
                "exhausted",
                format!("{used} tokens used of the budget of {}", l.token_budget),
            ))
        } else if stalled(&tx, &l).await? {
            Some((
                "stalled",
                format!(
                    "{} iterations in a row left the workdir as it was",
                    l.no_progress_after
                ),
            ))
        } else {
            None
        };
        if let Some((state, reason)) = ending {
            settle(&tx, &l, &Principal::System, state, Some(&reason)).await?;
            tx.commit().await?;
            return Ok(true);
        }
        let number = done + 1;
        // RW-6: an iteration starts with nobody watching, so it waits for the
        // starter's monthly budget as a routine firing does. The loop pauses
        // rather than ends: its starter resumes it once the limit allows.
        if l.state == "running"
            && let Budget::Spent(why) = unattended::budget(&tx, l.team, l.started_by).await?
        {
            let reason = format!("iteration {number} did not start: {why}");
            settle(&tx, &l, &Principal::System, "paused", Some(&reason)).await?;
            tx.commit().await?;
            return Ok(true);
        }
        tx.commit().await?;
        if l.state != "running" {
            return Ok(false);
        }
        self.start_iteration(control, &l, number, last.as_ref(), l.token_budget - used)
            .await
    }

    /// Start iteration `number` as the loop's starter, with the budget the
    /// loop has left.
    async fn start_iteration<R: HostRpc>(
        &self,
        control: &Control<R>,
        l: &Stored,
        number: i32,
        last: Option<&Recorded>,
        budget: i64,
    ) -> Result<bool> {
        let client = self.inner.pool.get().await?;
        let names = client
            .query_opt(
                "SELECT t.slug, m.name FROM teams t, machines m WHERE t.id = $1 AND m.id = $2",
                &[&l.team, &l.machine],
            )
            .await?;
        drop(client);
        let Some(names) = names else {
            return self
                .fail(l, "the loop's machine was deleted")
                .await
                .map(|()| true);
        };
        let (team, machine): (String, String) = (names.get(0), names.get(1));
        let new = NewThread {
            message: format!("{}\n\n{}", header(l, number, last), l.prompt),
            title: Some(format!(
                "Loop {} · iteration {number}",
                &l.id.simple().to_string()[..8]
            )),
            model: l.model.clone(),
            token_budget: Some(budget),
            mode: Some(l.mode.clone()),
            workdir: Some(l.workdir.clone()),
            verify: l.verify.clone(),
            id: None,
            turn_id: None,
        };
        let origin = Origin {
            loop_iteration: Some((l.id, number)),
            preamble: Some(preamble(l)),
            ..Origin::default()
        };
        match self
            .create_from_provider(control, &l.starter(), &team, &machine, new, origin, None)
            .await
        {
            Ok(_) => Ok(true),
            // Another runner started it first; any other conflict is
            // retried on the next tick.
            Err(Error::Conflict(why)) => {
                let client = self.inner.pool.get().await?;
                let started = client
                    .query_opt(
                        "SELECT 1 FROM threads WHERE loop_id = $1 AND loop_iteration = $2",
                        &[&l.id, &number],
                    )
                    .await?
                    .is_some();
                if started {
                    Ok(false)
                } else {
                    Err(Error::Conflict(why))
                }
            }
            // It would be refused every time: the loop cannot go on.
            Err(e @ (Error::Denied(_) | Error::NotFound(_) | Error::Invalid(_))) => {
                self.fail(l, &format!("iteration {number} could not start: {e}"))
                    .await?;
                Ok(true)
            }
            Err(e) => Err(e),
        }
    }

    async fn fail(&self, l: &Stored, reason: &str) -> Result<()> {
        let mut client = self.inner.pool.get().await?;
        let tx = client.transaction().await?;
        let l = load(&tx, l.id, true).await?;
        if !is_final(&l.state) {
            settle(&tx, &l, &Principal::System, "failed", Some(reason)).await?;
        }
        tx.commit().await?;
        Ok(())
    }

    /// Run `exit`, then print the workdir's state for its digest, as the
    /// thread's starter on its machine, in its workdir.
    pub(super) async fn check(&self, thread: &Thread, exit: &str) -> Result<Checked> {
        let (_cancel, cancelled) = watch::channel(None);
        let call = format!("loop-{}", Uuid::new_v4().simple());
        let mut session = match self.reach(thread, &call, &cancelled).await? {
            Reach::Ready(session) => session,
            Reach::Unreachable(outcome) => return Ok(Checked::Unreachable(outcome.text)),
            Reach::AccessLost(why) => return Ok(Checked::Unreachable(why)),
        };
        let ran = session
            .key
            .run(
                &session.target,
                &group_script(&thread.workdir, exit),
                None,
                VERIFY_TIMEOUT,
                &mut session.flag,
            )
            .await;
        let ran = match ran {
            Ok(ran) => ran,
            Err(e) => {
                session.close().await;
                return Ok(Checked::Unreachable(e.to_string()));
            }
        };
        let state = session
            .key
            .run(
                &session.target,
                &group_script(&thread.workdir, STATE_SCRIPT),
                None,
                STATE_TIMEOUT,
                &mut session.flag,
            )
            .await;
        session.close().await;
        let state = match state {
            Ok(state)
                if state.status == Some(0)
                    && !state.timed_out
                    && !state.cancelled
                    && state.dropped == 0 =>
            {
                state
            }
            Ok(state) => {
                return Ok(Checked::Unreachable(format!(
                    "the workdir's state could not be read: {}",
                    cut_end(&String::from_utf8_lossy(&state.stderr), 500)
                )));
            }
            Err(e) => return Ok(Checked::Unreachable(e.to_string())),
        };
        let Ok(receipt_text) = std::str::from_utf8(&state.stdout) else {
            return Ok(Checked::Unreachable(
                "invalid workdir digest receipt".into(),
            ));
        };
        let mut receipt = receipt_text.split_ascii_whitespace();
        let digest = match (receipt.next(), receipt.next(), receipt.next()) {
            (Some(digest), Some("-"), None)
                if digest.len() == 64 && digest.bytes().all(|byte| byte.is_ascii_hexdigit()) =>
            {
                digest.to_owned()
            }
            _ => {
                return Ok(Checked::Unreachable(
                    "invalid workdir digest receipt".into(),
                ));
            }
        };
        let mut output = format!(
            "{}{}",
            String::from_utf8_lossy(&ran.stdout),
            String::from_utf8_lossy(&ran.stderr)
        );
        if ran.timed_out {
            output.push_str(&format!(
                "\n[timed out after {} s]",
                VERIFY_TIMEOUT.as_secs()
            ));
        }
        Ok(Checked::Ran {
            status: ran.status,
            output: cut_end(&output, OUTPUT_KEEP),
            digest,
        })
    }

    /// The loop, if the caller may do `action` on its machine; returns who
    /// started it.
    async fn loop_on<R: HostRpc>(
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
                "SELECT started_by FROM loops WHERE id = $1 AND machine_id = $2",
                &[&id, &machine.id],
            )
            .await?
            .map(|r| r.get(0))
            .ok_or_else(|| Error::NotFound(format!("no loop {id} on this machine")))
    }

    /// A person's move: from one of `from` to `to`.
    async fn move_loop(
        &self,
        who: &Principal,
        id: Uuid,
        from: &[&str],
        to: &str,
        reason: &str,
    ) -> Result<()> {
        let mut client = self.inner.pool.get().await?;
        let tx = client.transaction().await?;
        let l = load(&tx, id, true).await?;
        if !from.contains(&l.state.as_str()) {
            return Err(Error::Conflict(format!("the loop is {}", l.state)));
        }
        let reason = (to != "running").then_some(reason);
        tx.execute(
            "UPDATE loops SET state = $2, reason = $3 WHERE id = $1",
            &[&id, &to, &reason],
        )
        .await?;
        audit::record(
            &tx,
            Event {
                actor: who,
                action: match to {
                    "paused" => "loop.pause",
                    "running" => "loop.resume",
                    _ => "loop.stop",
                },
                outcome: Outcome::Ok,
                team: Some(l.team),
                machine: Some(l.machine),
                host: None,
                detail: json!({"loop": id}),
            },
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }

    async fn loop_json(&self, id: Uuid) -> Result<Value> {
        let client = self.inner.pool.get().await?;
        let row = client
            .query_one(
                "SELECT l.id, l.workdir, l.prompt, l.exit, l.verify, l.max_iterations, l.token_budget,
                        l.no_progress_after, l.carry_exit_output, l.mode, l.model, l.state, l.reason,
                        extract(epoch FROM l.created_at)::bigint, extract(epoch FROM l.ended_at)::bigint,
                        coalesce(u.display_name, u.email), l.started_by
                   FROM loops l JOIN users u ON u.id = l.started_by WHERE l.id = $1",
                &[&id],
            )
            .await?;
        let used = tokens_used(&*client, id).await?;
        let current = client
            .query_opt(
                "SELECT id, loop_iteration, state FROM threads
                  WHERE loop_id = $1 ORDER BY loop_iteration DESC LIMIT 1",
                &[&id],
            )
            .await?
            .map(|r| {
                json!({"thread": r.get::<_, Uuid>(0), "number": r.get::<_, i32>(1),
                       "state": r.get::<_, String>(2)})
            });
        let iterations: Vec<Value> = client
            .query(
                "SELECT number, thread_id, outcome, exit_status, output, tokens, digest,
                        extract(epoch FROM started_at)::bigint, extract(epoch FROM ended_at)::bigint
                   FROM loop_iterations WHERE loop_id = $1 ORDER BY number",
                &[&id],
            )
            .await?
            .iter()
            .map(|r| {
                json!({
                    "number": r.get::<_, i32>(0), "thread": r.get::<_, Uuid>(1),
                    "outcome": r.get::<_, String>(2), "exit_status": r.get::<_, Option<i32>>(3),
                    "output": r.get::<_, String>(4), "tokens": r.get::<_, i64>(5),
                    "digest": r.get::<_, String>(6), "started_at_unix": r.get::<_, i64>(7),
                    "ended_at_unix": r.get::<_, i64>(8),
                })
            })
            .collect();
        Ok(json!({
            "id": row.get::<_, Uuid>(0),
            "workdir": row.get::<_, String>(1),
            "prompt": row.get::<_, String>(2),
            "exit": row.get::<_, String>(3),
            "verify": row.get::<_, Option<String>>(4),
            "max_iterations": row.get::<_, i32>(5),
            "token_budget": row.get::<_, i64>(6),
            "tokens_used": used,
            "no_progress_after": row.get::<_, i32>(7),
            "carry_exit_output": row.get::<_, bool>(8),
            "mode": row.get::<_, String>(9),
            "model": row.get::<_, Option<String>>(10),
            "state": row.get::<_, String>(11),
            "reason": row.get::<_, Option<String>>(12),
            "created_at_unix": row.get::<_, i64>(13),
            "ended_at_unix": row.get::<_, Option<i64>>(14),
            "started_by": row.get::<_, Option<String>>(15),
            // Only the starter resumes a loop: the console offers Resume to them.
            "started_by_id": row.get::<_, Uuid>(16),
            "current": current,
            "iterations": iterations,
        }))
    }
}

/// Whether the last `no_progress_after` iterations each left the workdir as
/// the one before had: that many in a row changed nothing. The first
/// iteration has nothing to compare with, so it always counts as progress.
async fn stalled(client: &impl GenericClient, l: &Stored) -> Result<bool> {
    let digests: Vec<String> = client
        .query(
            "SELECT digest FROM loop_iterations WHERE loop_id = $1 ORDER BY number DESC LIMIT $2",
            &[&l.id, &(i64::from(l.no_progress_after) + 1)],
        )
        .await?
        .iter()
        .map(|r| r.get(0))
        .collect();
    Ok(digests.len() as i64 == i64::from(l.no_progress_after) + 1
        && digests.windows(2).all(|w| w[0] == w[1]))
}

/// What every iteration's system text says about the loop. The model
/// cannot end a loop: only the check can.
fn preamble(l: &Stored) -> String {
    format!(
        "You are one iteration of a loop. Each iteration is a new thread with the same prompt and \
         no memory of the others: what earlier iterations did is in the files in {workdir}. When \
         you finish, Hearth runs `{exit}` in {workdir}. The loop ends only when that command \
         exits 0, when it reaches its cap of {max} iterations or its token budget, or when a \
         person stops it. Saying you are done does not end it. Leave the work where the next \
         iteration can pick it up.",
        workdir = l.workdir,
        exit = l.exit,
        max = l.max_iterations,
    )
}

/// The fixed header of an iteration's first message: its number, the cap,
/// and, when the loop carries it, how the last check went.
fn header(l: &Stored, number: i32, last: Option<&Recorded>) -> String {
    let mut text = format!("Loop iteration {number} of at most {}.", l.max_iterations);
    if l.carry_exit_output
        && let Some(last) = last
    {
        let status = last
            .exit_status
            .map_or_else(|| "did not finish".to_owned(), |s| format!("exited {s}"));
        text.push_str(&format!(
            "\nThe last check, `{}`, {status}. The end of its output:\n----\n{}\n----",
            l.exit,
            last.output.trim_end()
        ));
    }
    text
}

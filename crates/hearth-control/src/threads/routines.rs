//! Routines: scheduled prompts (T-D16). A routine is a stored spawn payload
//! (T-D13) and a schedule; each firing starts a fresh thread, as the person
//! the routine runs as, through the same `create` a person's request goes
//! through. Nothing else defines what a routine does.
//!
//! - A scheduled time fires at most once (a unique row per routine and time).
//! - A firing while the routine's last thread still works is recorded as
//!   skipped, never queued.
//! - Missed times (the control plane was down) fire once, late, not once per
//!   missed time.
//! - If the person it runs as can no longer start threads on the machine,
//!   the routine pauses and says why.
//! - Before a firing starts its thread, the person's monthly budget, then the
//!   routine's wake check, may settle it without one
//!   (docs/plans/routine-wake-check.md): `skipped_budget` leaves the routine
//!   scheduled, `skipped_quiet` found nothing new. A firing by hand skips the
//!   wake check but not the budget.

use std::time::Duration;

use jiff::Timestamp;
use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;

use super::teammates::{self, Mate};
use super::unattended::{self, Budget, WakeCheck, Woke};
use super::{NewThread, Origin, Threads, check_message, check_mode, check_verify, check_workdir};
use crate::authz::Action;
use crate::db::GenericClient;
use crate::hostrpc::HostRpc;
use crate::principal::Principal;
use crate::schedule::Schedule;
use crate::service::Control;
use crate::{Error, Result};

/// A firing's thread budget when the routine names none.
pub const DEFAULT_TOKEN_BUDGET: i64 = 200_000;
/// Firings come at least this far apart unless the operator says otherwise.
pub const DEFAULT_MIN_INTERVAL: Duration = Duration::from_secs(300);
/// A firing still being started after this long was cut off by a restart.
const STARTING_TIMEOUT_SECS: i64 = 300;
/// Thread states in which a routine's last thread still works.
const BUSY: &str = "('running', 'waiting_approval', 'waiting_budget')";

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NewRoutine {
    pub name: String,
    pub schedule: String,
    /// An IANA zone; UTC when omitted.
    #[serde(default)]
    pub time_zone: Option<String>,
    pub message: String,
    #[serde(default)]
    pub model: Option<String>,
    /// Runtime provider; defaults to the teammate's provider, then built-in.
    #[serde(default)]
    pub provider: Option<String>,
    #[serde(default)]
    pub mode: Option<String>,
    #[serde(default)]
    pub workdir: Option<String>,
    #[serde(default)]
    pub verify: Option<String>,
    #[serde(default)]
    pub token_budget: Option<i64>,
    /// A teammate whose work the firings are; it must live on this machine.
    /// The payload's defaults then come from the teammate.
    #[serde(default)]
    pub teammate: Option<String>,
    /// `ready_tasks` or `machine_activity`; none when omitted or empty.
    #[serde(default)]
    pub wake_check: Option<String>,
}

/// A change to a routine. An empty `model`, `verify` or `wake_check` clears
/// it.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RoutineChange {
    pub name: Option<String>,
    pub schedule: Option<String>,
    pub time_zone: Option<String>,
    pub message: Option<String>,
    pub model: Option<String>,
    pub provider: Option<String>,
    pub mode: Option<String>,
    pub workdir: Option<String>,
    pub verify: Option<String>,
    pub token_budget: Option<i64>,
    /// A teammate's handle; empty for none.
    pub teammate: Option<String>,
    pub wake_check: Option<String>,
    /// False pauses, true resumes.
    pub enabled: Option<bool>,
}

/// What became of a firing that did not fail.
enum Fired {
    Started(Uuid),
    /// Settled without a thread, for this reason.
    Skipped(String),
}

/// What happens to a firing before its thread starts.
enum Gate {
    /// Start the thread; `note` follows the message, `detail` goes on the
    /// firing, `seen` is a wake check's position.
    Go {
        note: Option<String>,
        detail: Option<String>,
        seen: Option<i64>,
    },
    /// Settle the firing as `outcome` without a thread.
    Skip {
        outcome: &'static str,
        detail: String,
        seen: Option<i64>,
    },
}

/// What a routine is, as stored.
struct Stored {
    id: Uuid,
    team: Uuid,
    machine: Uuid,
    name: String,
    schedule: String,
    time_zone: String,
    message: String,
    model: Option<String>,
    provider: String,
    mode: String,
    workdir: String,
    verify: Option<String>,
    token_budget: i64,
    runs_as: Uuid,
    enabled: bool,
    removed: bool,
    teammate: Option<Uuid>,
    requires_verify_review: bool,
    /// As stored; the column's CHECK admits only names [`WakeCheck::parse`]
    /// reads.
    wake_check: Option<String>,
}

const STORED: &str = "id, team_id, machine_id, name, schedule, time_zone, message, model, mode, \
    workdir, verify, token_budget, runs_as, enabled, removed_at IS NOT NULL, teammate_id, requires_verify_review, provider, \
    wake_check";

impl Stored {
    fn from_row(r: &tokio_postgres::Row) -> Self {
        Self {
            id: r.get(0),
            team: r.get(1),
            machine: r.get(2),
            name: r.get(3),
            schedule: r.get(4),
            time_zone: r.get(5),
            message: r.get(6),
            model: r.get(7),
            mode: r.get(8),
            workdir: r.get(9),
            verify: r.get(10),
            token_budget: r.get(11),
            runs_as: r.get(12),
            enabled: r.get(13),
            removed: r.get(14),
            teammate: r.get(15),
            requires_verify_review: r.get(16),
            provider: r.get(17),
            wake_check: r.get(18),
        }
    }
}

impl Threads {
    /// The machine's routines, each with its last firing.
    pub async fn routines<R: HostRpc>(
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
                "SELECT id FROM routines WHERE machine_id = $1 AND removed_at IS NULL
                  ORDER BY lower(name)",
                &[&machine.id],
            )
            .await?
            .iter()
            .map(|r| r.get(0))
            .collect();
        let mut out = Vec::with_capacity(ids.len());
        for id in ids {
            out.push(routine_json(&*client, id).await?);
        }
        Ok(out)
    }

    pub async fn create_routine<R: HostRpc>(
        &self,
        control: &Control<R>,
        who: &Principal,
        team: &str,
        machine: &str,
        new: NewRoutine,
    ) -> Result<Value> {
        let user = person(who)?;
        let (machine, _, target) = control
            .machine_for(who, team, machine, Action::CreateRoutine)
            .await?;
        let name = check_name(&new.name)?;
        let zone = new.time_zone.unwrap_or_else(|| "UTC".into());
        let schedule = self.check_schedule(&new.schedule, &zone)?;
        let mate = match new.teammate.as_deref().filter(|h| !h.is_empty()) {
            Some(handle) => Some(self.home_mate(machine.team_id, machine.id, handle).await?),
            None => None,
        };
        if let Some(mate) = &mate {
            mate.require_reviewed_verify()?;
        }
        let model = self.check_model(
            new.model
                .or_else(|| mate.as_ref().and_then(|m| m.model.clone())),
        )?;
        let provider = new
            .provider
            .or_else(|| mate.as_ref().map(|m| m.provider.clone()))
            .unwrap_or_else(|| "builtin".into());
        self.check_provider_selection(Some(&provider), model.as_deref(), machine.id)
            .await?;
        check_message(&new.message)?;
        let mode = new
            .mode
            .or_else(|| mate.as_ref().map(|m| m.mode.clone()))
            .unwrap_or_else(|| "ask".into());
        check_mode(&mode)?;
        if mode == "auto" {
            who.require_recent_sign_in("Auto mode on a routine")?;
        }
        let workdir = new
            .workdir
            .or_else(|| mate.as_ref().map(|m| m.workdir.clone()))
            .unwrap_or_else(|| "~".into());
        check_workdir(&workdir)?;
        let verify = new
            .verify
            .or_else(|| mate.as_ref().and_then(|m| m.verify.clone()))
            .filter(|v| !v.is_empty());
        check_verify(verify.as_deref())?;
        let budget = check_budget(
            new.token_budget
                .or_else(|| mate.as_ref().map(|m| m.token_budget))
                .unwrap_or(DEFAULT_TOKEN_BUDGET),
        )?;
        let teammate = mate.as_ref().map(|m| m.id);
        let wake_check =
            WakeCheck::parse(new.wake_check.as_deref().unwrap_or_default())?.map(WakeCheck::as_str);
        let next = unix(schedule.next_after(Timestamp::now()));
        let id = Uuid::new_v4();
        let mut client = self.inner.pool.get().await?;
        let tx = client.transaction().await?;
        tx.execute(
            "INSERT INTO routines (id, team_id, machine_id, name, schedule, time_zone, message,
                                       model, mode, workdir, verify, token_budget, runs_as,
                                       next_due_at, created_by, teammate_id, provider, wake_check)
                 VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13,
                         to_timestamp($14::bigint), $13, $15, $16, $17)",
            &[
                &id,
                &machine.team_id,
                &machine.id,
                &name,
                &schedule.expression(),
                &zone,
                &new.message,
                &model,
                &mode,
                &workdir,
                &verify,
                &budget,
                &user,
                &next,
                &teammate,
                &provider,
                &wake_check,
            ],
        )
        .await
        .map_err(|e| taken(e, &name))?;
        control.audit_in(
            &tx, who, Action::CreateRoutine, crate::audit::Outcome::Ok,
            crate::service::Target { team: target.team, machine: Some(machine.id), host: None },
            json!({"routine": id, "name": name, "schedule": schedule.expression(), "time_zone": zone,
                   "wake_check": wake_check}),
        ).await?;
        tx.commit().await?;
        routine_json(&*client, id).await
    }

    /// Change, pause or resume a routine. Changing what it does, or
    /// resuming it, makes the person asking the one it runs as.
    pub async fn update_routine<R: HostRpc>(
        &self,
        control: &Control<R>,
        who: &Principal,
        id: Uuid,
        change: RoutineChange,
    ) -> Result<Value> {
        let user = person(who)?;
        let validate_selection =
            change.provider.is_some() || change.model.is_some() || change.enabled == Some(true);
        let mut client = self.inner.pool.get().await?;
        let tx = client.transaction().await?;
        let mut r = locked(&tx, id).await?;
        control
            .require_on(who, Action::UpdateRoutine, r.team, r.machine)
            .await?;
        // An `auto` routine runs what it says with nobody present, so changing
        // anything about one is as strong as switching it on.
        if r.mode == "auto" || change.mode.as_deref() == Some("auto") {
            who.require_recent_sign_in("Changing an auto routine")?;
        }
        if r.requires_verify_review && change.verify.is_none() {
            return Err(Error::Invalid(
                "review and explicitly save this routine's verification command first".into(),
            ));
        }
        let mut reschedule = false;
        let mut takes_over = false;
        if let Some(name) = &change.name {
            r.name = check_name(name)?;
        }
        if change.schedule.is_some() || change.time_zone.is_some() {
            r.schedule = change.schedule.unwrap_or(r.schedule);
            r.time_zone = change.time_zone.unwrap_or(r.time_zone);
            reschedule = true;
            takes_over = true;
        }
        let schedule = self.check_schedule(&r.schedule, &r.time_zone)?;
        r.schedule = schedule.expression().to_owned();
        if let Some(message) = change.message {
            check_message(&message)?;
            r.message = message;
            takes_over = true;
        }
        if let Some(model) = change.model {
            r.model = self.check_model(Some(model).filter(|m| !m.is_empty()))?;
            takes_over = true;
        }
        if let Some(provider) = change.provider {
            r.provider = provider;
            takes_over = true;
        }
        // An operator can still pause a template whose provider is unavailable.
        // Resuming or changing its selection must qualify the entire pair.
        if validate_selection {
            self.check_provider_selection(Some(&r.provider), r.model.as_deref(), r.machine)
                .await?;
        }
        if let Some(mode) = change.mode {
            check_mode(&mode)?;
            r.mode = mode;
            takes_over = true;
        }
        if let Some(workdir) = change.workdir {
            check_workdir(&workdir)?;
            r.workdir = workdir;
            takes_over = true;
        }
        if let Some(verify) = change.verify {
            let verify = Some(verify).filter(|v| !v.is_empty());
            check_verify(verify.as_deref())?;
            r.verify = verify;
            r.requires_verify_review = false;
            takes_over = true;
        }
        if let Some(budget) = change.token_budget {
            r.token_budget = check_budget(budget)?;
            takes_over = true;
        }
        if let Some(handle) = change.teammate {
            r.teammate = match handle.as_str() {
                "" => None,
                h => Some(self.home_mate(r.team, r.machine, h).await?.id),
            };
            takes_over = true;
        }
        // What a check reads, it reads as the person the routine runs as.
        if let Some(name) = change.wake_check {
            r.wake_check = WakeCheck::parse(&name)?.map(|c| c.as_str().to_owned());
            takes_over = true;
        }
        match change.enabled {
            Some(true) if !r.enabled => {
                r.enabled = true;
                reschedule = true;
                takes_over = true;
            }
            Some(false) => r.enabled = false,
            _ => {}
        }
        if takes_over {
            r.runs_as = user;
        }
        let next = if !r.enabled {
            None
        } else if reschedule {
            // Never a time that already fired, even if this clock is behind
            // the one that fired it.
            let last: Option<i64> = tx
                .query_one(
                    "SELECT extract(epoch FROM max(due_at))::bigint FROM routine_firings
                      WHERE routine_id = $1 AND manual_by IS NULL",
                    &[&id],
                )
                .await?
                .get(0);
            let now = Timestamp::now();
            let from = last
                .and_then(|s| Timestamp::from_second(s).ok())
                .map_or(now, |last| last.max(now));
            unix(schedule.next_after(from))
        } else {
            tx.query_one(
                "SELECT extract(epoch FROM next_due_at)::bigint FROM routines WHERE id = $1",
                &[&id],
            )
            .await?
            .get(0)
        };
        tx.execute(
            "UPDATE routines SET name = $2, schedule = $3, time_zone = $4, message = $5, model = $6,
                    mode = $7, workdir = $8, verify = $9, token_budget = $10, runs_as = $11,
                    enabled = $12, paused_reason = NULL, next_due_at = to_timestamp($13::bigint),
                    teammate_id = $14, requires_verify_review = $15, provider = $16, wake_check = $17,
                    updated_at = clock_timestamp()
              WHERE id = $1",
            &[
                &id,
                &r.name,
                &r.schedule,
                &r.time_zone,
                &r.message,
                &r.model,
                &r.mode,
                &r.workdir,
                &r.verify,
                &r.token_budget,
                &r.runs_as,
                &r.enabled,
                &next,
                &r.teammate,
                &r.requires_verify_review,
                &r.provider,
                &r.wake_check,
            ],
        )
        .await
        .map_err(|e| taken(e, &r.name))?;
        crate::audit::record(
            &tx,
            crate::audit::Event {
                actor: who,
                action: Action::UpdateRoutine.name(),
                outcome: crate::audit::Outcome::Ok,
                team: Some(r.team),
                machine: Some(r.machine),
                host: None,
                detail: json!({"routine": id, "enabled": r.enabled, "runs_as": r.runs_as,
                "verify": r.verify, "wake_check": r.wake_check}),
            },
        )
        .await?;
        tx.commit().await?;
        routine_json(&*client, id).await
    }

    /// Remove a routine. Its firings and threads stay; a thread it started
    /// carries on.
    pub async fn remove_routine<R: HostRpc>(
        &self,
        control: &Control<R>,
        who: &Principal,
        id: Uuid,
    ) -> Result<()> {
        let user = person(who)?;
        let mut client = self.inner.pool.get().await?;
        let tx = client.transaction().await?;
        let r = locked(&tx, id).await?;
        control
            .require_on(who, Action::RemoveRoutine, r.team, r.machine)
            .await?;
        tx.execute(
            "UPDATE routines SET enabled = false, paused_reason = NULL, next_due_at = NULL,
                    removed_at = clock_timestamp(), removed_by = $2, updated_at = clock_timestamp()
              WHERE id = $1",
            &[&id, &user],
        )
        .await?;
        control
            .audit_in(
                &tx,
                who,
                Action::RemoveRoutine,
                crate::audit::Outcome::Ok,
                crate::service::Target {
                    team: Some(r.team),
                    machine: Some(r.machine),
                    host: None,
                },
                json!({"routine": id, "name": r.name}),
            )
            .await?;
        tx.commit().await?;
        Ok(())
    }

    /// Fire a routine now, as the person asking. Refused while its last
    /// thread still works, and once the person's monthly budget is spent
    /// (RW-5); its wake check does not run, since a person asked.
    pub async fn run_routine<R: HostRpc>(
        &self,
        control: &Control<R>,
        who: &Principal,
        id: Uuid,
    ) -> Result<Uuid> {
        let user = person(who)?;
        let (r, firing) = {
            let mut client = self.inner.pool.get().await?;
            let tx = client.transaction().await?;
            let r = locked(&tx, id).await?;
            control
                .require_on(who, Action::RunRoutine, r.team, r.machine)
                .await?;
            if r.mode == "auto" {
                who.require_browser("Running an auto routine")?;
            }
            if busy(&tx, id).await? {
                return Err(Error::Conflict(format!(
                    "{}'s last thread is still working",
                    r.name
                )));
            }
            if let Some(mate) = r.teammate
                && teammate_reserved(&tx, mate).await?
            {
                return Err(Error::Conflict(format!(
                    "{}'s teammate is busy; run it when it is free",
                    r.name
                )));
            }
            let firing: i64 = tx
                .query_one(
                    "INSERT INTO routine_firings (routine_id, due_at, manual_by)
                     VALUES ($1, clock_timestamp(), $2) RETURNING id",
                    &[&id, &user],
                )
                .await?
                .get(0);
            control
                .audit_in(
                    &tx,
                    who,
                    Action::RunRoutine,
                    crate::audit::Outcome::Ok,
                    crate::service::Target {
                        team: Some(r.team),
                        machine: Some(r.machine),
                        host: None,
                    },
                    json!({"routine": id, "firing": firing}),
                )
                .await?;
            tx.commit().await?;
            (r, firing)
        };
        match self.start_firing(control, who, &r, firing, None).await? {
            Fired::Started(thread) => Ok(thread),
            Fired::Skipped(why) => Err(Error::Conflict(format!("{} did not start: {why}", r.name))),
        }
    }

    /// A routine's firings, newest first.
    pub async fn routine_firings<R: HostRpc>(
        &self,
        control: &Control<R>,
        who: &Principal,
        id: Uuid,
    ) -> Result<Vec<Value>> {
        let client = self.inner.pool.get().await?;
        let row = client
            .query_opt(
                "SELECT team_id, machine_id FROM routines WHERE id = $1",
                &[&id],
            )
            .await?
            .ok_or_else(|| Error::NotFound(format!("no routine {id}")))?;
        control
            .require_on(who, Action::ViewThread, row.get(0), row.get(1))
            .await?;
        Ok(client
            .query(
                &format!("{FIRINGS} WHERE f.routine_id = $1 ORDER BY f.id DESC LIMIT 100"),
                &[&id],
            )
            .await?
            .iter()
            .map(firing_json)
            .collect())
    }

    /// Fire every routine due by `now`; returns how many threads started.
    /// The control plane calls it every few seconds; tests pass their own
    /// clock.
    pub async fn fire_due_routines<R: HostRpc>(
        &self,
        control: &Control<R>,
        now: Timestamp,
    ) -> Result<usize> {
        self.settle_cut_off_firings().await?;
        let mut started = 0;
        // Bounded per call, so one sweep cannot run away.
        for _ in 0..100 {
            let Some((r, firing, due)) = self.claim_due(now).await? else {
                break;
            };
            let Some(firing) = firing else { continue };
            let who = Principal::User {
                id: r.runs_as,
                instance_admin: false,
                via: crate::principal::Via::Internal,
            };
            match self
                .start_firing(control, &who, &r, firing, Some(due))
                .await
            {
                Ok(Fired::Started(_)) => started += 1,
                Ok(Fired::Skipped(_)) => {}
                Err(e) => eprintln!("hearth-control: routine {} did not start: {e}", r.id),
            }
        }
        Ok(started)
    }

    /// Take the routine due soonest, move it to its next time, and record
    /// its firing: settled as skipped when its last thread still works, else
    /// open for [`start_firing`]. `None` when nothing is due; a firing of
    /// `None` when this time had already fired.
    async fn claim_due(&self, now: Timestamp) -> Result<Option<(Stored, Option<i64>, Timestamp)>> {
        let mut client = self.inner.pool.get().await?;
        let tx = client.transaction().await?;
        let Some(row) = tx
            .query_opt(
                &format!(
                    "SELECT {STORED}, extract(epoch FROM next_due_at)::bigint AS due_at_unix FROM routines
                      WHERE next_due_at <= to_timestamp($1::bigint)
                      ORDER BY next_due_at LIMIT 1 FOR UPDATE SKIP LOCKED"
                ),
                &[&now.as_second()],
            )
            .await?
        else {
            return Ok(None);
        };
        let r = Stored::from_row(&row);
        let due_unix: i64 = row.get("due_at_unix");
        let due = Timestamp::from_second(due_unix).map_err(|e| Error::Internal(e.to_string()))?;
        let schedule = match Schedule::parse(&r.schedule, &r.time_zone) {
            Ok(s) => s,
            Err(why) => {
                pause(&tx, r.id, &format!("its schedule no longer reads: {why}")).await?;
                tx.commit().await?;
                return Ok(Some((r, None, due)));
            }
        };
        // Missed times fire once: the next time counts from now.
        let next = unix(schedule.next_after(due.max(now)));
        tx.execute(
            "UPDATE routines SET next_due_at = to_timestamp($2::bigint) WHERE id = $1",
            &[&r.id, &next],
        )
        .await?;
        let skip = if busy(&tx, r.id).await? {
            Some("its last thread was still working")
        } else if match r.teammate {
            Some(mate) => teammate_reserved(&tx, mate).await?,
            None => false,
        } {
            Some("its teammate was busy")
        } else {
            None
        };
        let is_busy = skip.is_some();
        let firing: Option<i64> = tx
            .query_opt(
                "INSERT INTO routine_firings (routine_id, due_at, outcome, detail)
                 VALUES ($1, to_timestamp($2::bigint), $3, $4)
                 ON CONFLICT (routine_id, due_at) DO NOTHING RETURNING id",
                &[&r.id, &due_unix, &is_busy.then_some("skipped_busy"), &skip],
            )
            .await?
            .map(|row| row.get(0));
        tx.commit().await?;
        Ok(Some((r, firing.filter(|_| !is_busy), due)))
    }

    /// Start a firing's thread as `who` and settle the firing; `due` is
    /// `None` when a person ran it by hand. [`Self::gate`] may settle it
    /// without a thread first. A refusal pauses the routine: it would be
    /// refused every time.
    async fn start_firing<R: HostRpc>(
        &self,
        control: &Control<R>,
        who: &Principal,
        r: &Stored,
        firing: i64,
        due: Option<Timestamp>,
    ) -> Result<Fired> {
        let (note, detail, seen) = match self.gate(control, who, r, due.is_none()).await {
            Ok(Gate::Go { note, detail, seen }) => (note, detail, seen),
            Ok(Gate::Skip {
                outcome,
                detail,
                seen,
            }) => {
                settle(&self.inner.pool, firing, outcome, Some(&detail), seen).await?;
                return Ok(Fired::Skipped(detail));
            }
            Err(e) => return self.refused(control, r, firing, e).await,
        };
        match self
            .fire(control, who, r, firing, due, note.as_deref())
            .await
        {
            Ok(thread) => {
                settle(&self.inner.pool, firing, "started", detail.as_deref(), seen).await?;
                Ok(Fired::Started(thread))
            }
            Err(e) => self.refused(control, r, firing, e).await,
        }
    }

    /// What a firing must pass before its thread starts, cheapest first:
    /// the person's access, a reviewed verification command, the person's
    /// monthly budget, then (for a scheduled firing) the wake check. Nothing
    /// is read before access holds. A budget or check that cannot be read
    /// skips the firing as `failed` (RW-2): firing anyway would spend what
    /// they are there to save.
    async fn gate<R: HostRpc>(
        &self,
        control: &Control<R>,
        who: &Principal,
        r: &Stored,
        by_hand: bool,
    ) -> Result<Gate> {
        control
            .require_on(who, Action::CreateThread, r.team, r.machine)
            .await?;
        if r.requires_verify_review {
            return Err(Error::Denied(
                "review and explicitly save this routine's verification command first".into(),
            ));
        }
        let person = person(who)?;
        let client = self.inner.pool.get().await?;
        let unpriced = match unattended::budget(&*client, r.team, person).await {
            Ok(Budget::Open { unpriced }) => unpriced,
            Ok(Budget::Spent(why)) => {
                return Ok(Gate::Skip {
                    outcome: "skipped_budget",
                    detail: clip(&why),
                    seen: None,
                });
            }
            Err(e) => {
                return Ok(Gate::Skip {
                    outcome: "failed",
                    detail: clip(&format!("the budget could not be read: {e}")),
                    seen: None,
                });
            }
        };
        let priced = unpriced.then_some("calls without a price counted as zero against the budget");
        let check = match r.wake_check.as_deref() {
            Some(name) if !by_hand => WakeCheck::parse(name),
            _ => Ok(None),
        };
        let woke = match check {
            Ok(None) => None,
            Ok(Some(check)) => {
                Some(unattended::wake(&*client, check, r.id, r.team, r.machine).await)
            }
            Err(e) => Some(Err(e)),
        };
        Ok(match woke {
            None => Gate::Go {
                note: None,
                detail: priced.map(str::to_owned),
                seen: None,
            },
            Some(Err(e)) => Gate::Skip {
                outcome: "failed",
                detail: clip(&format!("the wake check could not run: {e}")),
                seen: None,
            },
            Some(Ok(Woke::Quiet { detail, seen })) => Gate::Skip {
                outcome: "skipped_quiet",
                detail: clip(&detail),
                seen,
            },
            Some(Ok(Woke::Found { detail, note, seen })) => Gate::Go {
                note: Some(note),
                detail: Some(clip(&match priced {
                    Some(priced) => format!("{detail}; {priced}"),
                    None => detail,
                })),
                seen,
            },
        })
    }

    /// Settle a firing refused for `e`, pausing the routine when it would be
    /// refused every time.
    async fn refused<R: HostRpc>(
        &self,
        control: &Control<R>,
        r: &Stored,
        firing: i64,
        e: Error,
    ) -> Result<Fired> {
        let (outcome, pauses) = match &e {
            Error::Denied(_) | Error::NotFound(_) => ("skipped_access", true),
            Error::Invalid(_) => ("failed", true),
            _ => ("uncertain", false),
        };
        let detail = clip(&e.to_string());
        settle(&self.inner.pool, firing, outcome, Some(&detail), None).await?;
        if pauses {
            let mut client = self.inner.pool.get().await?;
            let tx = client.transaction().await?;
            pause(&tx, r.id, &detail).await?;
            control
                .audit_in(
                    &tx,
                    &Principal::System,
                    Action::UpdateRoutine,
                    crate::audit::Outcome::Ok,
                    crate::service::Target {
                        team: Some(r.team),
                        machine: Some(r.machine),
                        host: None,
                    },
                    json!({"routine": r.id, "paused": detail}),
                )
                .await?;
            tx.commit().await?;
        }
        Err(e)
    }

    async fn fire<R: HostRpc>(
        &self,
        control: &Control<R>,
        who: &Principal,
        r: &Stored,
        firing: i64,
        due: Option<Timestamp>,
        note: Option<&str>,
    ) -> Result<Uuid> {
        let client = self.inner.pool.get().await?;
        let names = client
            .query_opt(
                "SELECT t.slug, m.name FROM teams t, machines m WHERE t.id = $1 AND m.id = $2",
                &[&r.team, &r.machine],
            )
            .await?
            .ok_or_else(|| Error::NotFound("the routine's machine was deleted".into()))?;
        let (team, machine): (String, String) = (names.get(0), names.get(1));
        drop(client);
        let at = due.unwrap_or_else(Timestamp::now);
        let when = jiff::tz::TimeZone::get(&r.time_zone)
            .map(|tz| at.to_zoned(tz).strftime("%Y-%m-%d %H:%M %Z").to_string())
            .unwrap_or_else(|_| at.strftime("%Y-%m-%d %H:%M UTC").to_string());
        let by_hand = if due.is_none() { " (by hand)" } else { "" };
        let title: String = format!("{} · {when}{by_hand}", r.name)
            .chars()
            .take(200)
            .collect();
        let new = NewThread {
            message: match note {
                Some(note) => format!("{}\n\n{note}", r.message),
                None => r.message.clone(),
            },
            title: Some(title),
            model: r.model.clone(),
            token_budget: Some(r.token_budget),
            mode: Some(r.mode.clone()),
            workdir: Some(r.workdir.clone()),
            verify: r.verify.clone(),
            id: None,
            turn_id: None,
        };
        let thread = match r.teammate {
            // The teammate's work: its home, its brief and memory (TM-D6).
            Some(mate) => {
                let client = self.inner.pool.get().await?;
                let m = teammates::mate_by_id(&*client, mate).await?;
                drop(client);
                if m.removed {
                    return Err(Error::Invalid(format!(
                        "its teammate @{} was removed",
                        m.handle
                    )));
                }
                self.start_as_teammate(control, who, &m, new, None, Some(firing), &r.provider)
                    .await?
            }
            None => {
                self.create_from_provider(
                    control,
                    who,
                    &team,
                    &machine,
                    new,
                    Origin {
                        routine_firing: Some(firing),
                        ..Origin::default()
                    },
                    Some(&r.provider),
                )
                .await?
            }
        };
        Ok(thread.id)
    }

    /// Settle interrupted starts after locking out a late thread insertion.
    async fn settle_cut_off_firings(&self) -> Result<()> {
        let ids: Vec<i64> = self.inner.pool.get().await?.query(
            &format!("SELECT id FROM routine_firings WHERE outcome IS NULL AND fired_at < clock_timestamp() - interval '{STARTING_TIMEOUT_SECS} seconds'"),
            &[],
        ).await?.iter().map(|row| row.get(0)).collect();
        for id in ids {
            let mut client = self.inner.pool.get().await?;
            let tx = client.transaction().await?;
            if tx
                .query_opt(
                    "SELECT id FROM routine_firings WHERE id = $1 AND outcome IS NULL FOR UPDATE",
                    &[&id],
                )
                .await?
                .is_none()
            {
                continue;
            }
            let accepted: bool = tx.query_one(
                "SELECT EXISTS (SELECT 1 FROM threads t JOIN thread_events e ON e.thread_id = t.id WHERE t.routine_firing_id = $1 AND e.kind = 'user.message')",
                &[&id],
            ).await?.get(0);
            let (outcome, detail) = if accepted {
                ("started", None)
            } else {
                (
                    "uncertain",
                    Some("start outcome is uncertain; reconciliation required"),
                )
            };
            tx.execute("UPDATE routine_firings SET outcome = $2, detail = $3 WHERE id = $1 AND outcome IS NULL", &[&id, &outcome, &detail]).await?;
            tx.commit().await?;
        }
        Ok(())
    }

    /// The live teammate `handle` of `team`, which must live on `machine`.
    async fn home_mate(&self, team: Uuid, machine: Uuid, handle: &str) -> Result<Mate> {
        let client = self.inner.pool.get().await?;
        let m = teammates::mate_by_handle(&*client, team, handle).await?;
        if m.machine != machine {
            return Err(Error::Invalid(format!(
                "@{} lives on another machine; make the routine on its home",
                m.handle
            )));
        }
        Ok(m)
    }

    fn check_schedule(&self, expression: &str, zone: &str) -> Result<Schedule> {
        let schedule = Schedule::parse(expression, zone).map_err(Error::Invalid)?;
        let min = self.inner.routine_min_interval;
        let times = schedule.upcoming(Timestamp::now(), 50);
        if let Some(gap) = times
            .windows(2)
            .map(|w| w[1].as_second() - w[0].as_second())
            .find(|gap| *gap < min.as_secs() as i64)
        {
            return Err(Error::Invalid(format!(
                "{:?} fires {} apart; routines fire at most every {}",
                schedule.expression(),
                minutes(gap),
                minutes(min.as_secs() as i64)
            )));
        }
        Ok(schedule)
    }

    fn check_model(&self, model: Option<String>) -> Result<Option<String>> {
        if let Some(name) = &model
            && self.inner.models.get(name).is_none()
        {
            return Err(Error::Invalid(format!("no model named {name}")));
        }
        if model.is_none() && self.inner.models.default_name().is_none() {
            return Err(Error::Invalid("no model is configured for threads".into()));
        }
        Ok(model)
    }
}

fn person(who: &Principal) -> Result<Uuid> {
    who.user_id()
        .ok_or_else(|| Error::Denied("only people manage routines".into()))
}

fn check_name(name: &str) -> Result<String> {
    let name = name.trim();
    if name.is_empty() || name.chars().count() > 100 || name.chars().any(char::is_control) {
        return Err(Error::Invalid(
            "a routine's name has 1 to 100 printable characters".into(),
        ));
    }
    Ok(name.to_owned())
}

fn check_budget(budget: i64) -> Result<i64> {
    if budget <= 0 {
        return Err(Error::Invalid("token_budget must be positive".into()));
    }
    Ok(budget)
}

fn unix(t: Option<Timestamp>) -> Option<i64> {
    t.map(|t| t.as_second())
}

fn minutes(secs: i64) -> String {
    match secs {
        s if s % 3600 == 0 => format!("{} h", s / 3600),
        s if s % 60 == 0 => format!("{} min", s / 60),
        s => format!("{s} s"),
    }
}

fn clip(text: &str) -> String {
    text.chars().take(500).collect()
}

/// A routine for change, locked; refused once removed.
async fn locked(client: &impl crate::db::GenericClient, id: Uuid) -> Result<Stored> {
    let row = client
        .query_opt(
            &format!("SELECT {STORED} FROM routines WHERE id = $1 FOR UPDATE"),
            &[&id],
        )
        .await?
        .ok_or_else(|| Error::NotFound(format!("no routine {id}")))?;
    let r = Stored::from_row(&row);
    if r.removed {
        return Err(Error::NotFound(format!("routine {id} was removed")));
    }
    Ok(r)
}

/// Whether the routine's last thread still works, or a firing is still
/// starting one.
/// A02: whether the teammate is taken, under its row lock. Every path that
/// starts a teammate's work (an inbox ask in `claim_next`, a scheduled or a
/// manual firing here) checks under this lock and records its claim before
/// committing, so two of them cannot both find the teammate free.
async fn teammate_reserved(client: &impl crate::db::GenericClient, mate: Uuid) -> Result<bool> {
    client
        .execute("SELECT 1 FROM teammates WHERE id = $1 FOR UPDATE", &[&mate])
        .await?;
    teammates::busy(client, mate).await
}

async fn busy(client: &impl crate::db::GenericClient, id: Uuid) -> Result<bool> {
    Ok(client
        .query_one(
            &format!(
                "SELECT EXISTS (
                    SELECT 1 FROM routine_firings f
                     WHERE f.routine_id = $1
                       AND (f.outcome IS NULL
                            OR EXISTS (SELECT 1 FROM threads t
                                        WHERE t.routine_firing_id = f.id AND t.state IN {BUSY})))"
            ),
            &[&id],
        )
        .await?
        .get(0))
}

/// Pause a routine Hearth cannot fire, and tell the person it runs as and
/// its creator (TM-D10).
async fn pause(client: &impl crate::db::GenericClient, id: Uuid, why: &str) -> Result<()> {
    let Some(row) = client
        .query_opt(
            "UPDATE routines SET enabled = false, paused_reason = $2, next_due_at = NULL,
                    updated_at = clock_timestamp()
              WHERE id = $1 AND removed_at IS NULL
              RETURNING name, team_id, runs_as, created_by",
            &[&id, &clip(why)],
        )
        .await?
    else {
        return Ok(());
    };
    let (name, team, runs_as, creator): (String, Uuid, Uuid, Uuid) =
        (row.get(0), row.get(1), row.get(2), row.get(3));
    let mut people = vec![runs_as];
    if creator != runs_as {
        people.push(creator);
    }
    for user in people {
        crate::notifications::notify(
            client,
            crate::notifications::Note {
                user,
                team: Some(team),
                kind: "routine_paused",
                title: format!("Routine \"{name}\" paused"),
                body: why.to_owned(),
                thread: None,
                teammate: None,
                routine: Some(id),
            },
        )
        .await?;
    }
    Ok(())
}

/// Settle a firing once, with a wake check's position when one ran.
async fn settle(
    pool: &deadpool_postgres::Pool,
    firing: i64,
    outcome: &str,
    detail: Option<&str>,
    seen: Option<i64>,
) -> Result<()> {
    pool.get()
        .await?
        .execute(
            "UPDATE routine_firings SET outcome = $2, detail = $3, wake_seen = $4
              WHERE id = $1 AND outcome IS NULL",
            &[&firing, &outcome, &detail, &seen],
        )
        .await?;
    Ok(())
}

/// A routine's name is taken on its machine.
fn taken(e: tokio_postgres::Error, name: &str) -> Error {
    if e.code() == Some(&tokio_postgres::error::SqlState::UNIQUE_VIOLATION) {
        Error::Conflict(format!("this machine already has a routine named {name:?}"))
    } else {
        e.into()
    }
}

const FIRINGS: &str = "SELECT f.id, f.outcome, extract(epoch FROM f.due_at)::bigint,
        extract(epoch FROM f.fired_at)::bigint, (SELECT email FROM users WHERE id = f.manual_by),
        f.detail, t.id, t.title, t.state, f.wake_seen
   FROM routine_firings f LEFT JOIN threads t ON t.routine_firing_id = f.id";

fn firing_json(r: &tokio_postgres::Row) -> Value {
    let thread: Option<Uuid> = r.get(6);
    json!({
        "id": r.get::<_, i64>(0),
        // None while its thread is being started.
        "outcome": r.get::<_, Option<String>>(1),
        "due_at_unix": r.get::<_, i64>(2),
        "fired_at_unix": r.get::<_, i64>(3),
        "manual_by": r.get::<_, Option<String>>(4),
        "detail": r.get::<_, Option<String>>(5),
        // The machine event a `machine_activity` check read up to.
        "wake_seen": r.get::<_, Option<i64>>(9),
        "thread": thread.map(|id| json!({
            "id": id,
            "title": r.get::<_, String>(7),
            "state": r.get::<_, String>(8),
        })),
    })
}

async fn routine_json(client: &impl crate::db::GenericClient, id: Uuid) -> Result<Value> {
    let r = client
        .query_one(
            "SELECT r.id, r.name, r.schedule, r.time_zone, r.message, r.model, r.mode, r.workdir,
                    r.verify, r.token_budget, r.runs_as, u.email, r.enabled, r.paused_reason,
                    extract(epoch FROM r.next_due_at)::bigint,
                    extract(epoch FROM r.created_at)::bigint,
                    extract(epoch FROM r.updated_at)::bigint,
                    (SELECT handle FROM teammates WHERE id = r.teammate_id), r.requires_verify_review, r.provider,
                    r.wake_check
               FROM routines r JOIN users u ON u.id = r.runs_as
              WHERE r.id = $1",
            &[&id],
        )
        .await?;
    let last = client
        .query_opt(
            &format!("{FIRINGS} WHERE f.routine_id = $1 ORDER BY f.id DESC LIMIT 1"),
            &[&id],
        )
        .await?
        .as_ref()
        .map(firing_json);
    // The newest firings while they are quiet skips, so a run of them reads
    // as one line and the last firing that started stays in view.
    let streak = client
        .query_one(
            "SELECT count(*), extract(epoch FROM min(f.fired_at))::bigint FROM routine_firings f
              WHERE f.routine_id = $1 AND f.outcome = 'skipped_quiet'
                AND f.id > coalesce((SELECT max(o.id) FROM routine_firings o
                                      WHERE o.routine_id = $1
                                        AND o.outcome IS DISTINCT FROM 'skipped_quiet'), 0)",
            &[&id],
        )
        .await?;
    let quiet = (streak.get::<_, i64>(0) > 0).then(
        || json!({"count": streak.get::<_, i64>(0), "since_unix": streak.get::<_, Option<i64>>(1)}),
    );
    let last_started = client
        .query_opt(
            &format!(
                "{FIRINGS} WHERE f.routine_id = $1 AND f.outcome = 'started' ORDER BY f.id DESC LIMIT 1"
            ),
            &[&id],
        )
        .await?
        .as_ref()
        .map(firing_json);
    Ok(json!({
        "id": r.get::<_, Uuid>(0),
        "name": r.get::<_, String>(1),
        "schedule": r.get::<_, String>(2),
        "time_zone": r.get::<_, String>(3),
        "message": r.get::<_, String>(4),
        "model": r.get::<_, Option<String>>(5),
        "mode": r.get::<_, String>(6),
        "workdir": r.get::<_, String>(7),
        "verify": r.get::<_, Option<String>>(8),
        "token_budget": r.get::<_, i64>(9),
        "runs_as": r.get::<_, Uuid>(10),
        "runs_as_email": r.get::<_, Option<String>>(11),
        "enabled": r.get::<_, bool>(12),
        "paused_reason": r.get::<_, Option<String>>(13),
        "next_due_at_unix": r.get::<_, Option<i64>>(14),
        "created_at_unix": r.get::<_, i64>(15),
        "updated_at_unix": r.get::<_, i64>(16),
        "teammate": r.get::<_, Option<String>>(17),
        "requires_verify_review": r.get::<_, bool>(18),
        "provider": r.get::<_, String>(19),
        "wake_check": r.get::<_, Option<String>>(20),
        "last": last,
        "quiet": quiet,
        "last_started": last_started,
    }))
}

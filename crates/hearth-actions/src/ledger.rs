//! What a scale set owes GitHub and its machines: the plan's lifecycle, as a pure
//! state machine.
//!
//! It does nothing itself. It takes what happened ([`Ledger::apply`] and the
//! `machine_*` and `run_read` calls), with the time passed in, and says what to do
//! ([`Ledger::next`]). The caller carries each [`Command`] out and reports back, and
//! persists the rows. So every recovery case can be replayed with controlled time.
//!
//! A runner is not bound to a job until `JobStarted`, because GitHub picks which job
//! a runner takes. Handling a message twice is the same as handling it once.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::wire::{Job, JobEvent, Message, MessageId, RequestId, Statistics};

/// Seconds, from any fixed origin. Passed in so tests control time.
pub type Secs = u64;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Limits {
    pub max_runners: usize,
    /// A runner must be registered this long after being reserved.
    pub boot_deadline: Secs,
    /// How long a runner may wait with nothing for it before it is removed.
    pub spare_grace: Secs,
    pub max_job: Secs,
    /// Silence on an assigned job before its run is read, and between reads.
    pub quiet_assigned: Secs,
    pub recheck_assigned: Secs,
    /// The same for a job GitHub took back, which may wait long for its next turn.
    pub quiet_taken_back: Secs,
    pub recheck_taken_back: Secs,
    pub run_reads_per_pass: usize,
    pub run_reads_per_hour: usize,
    /// The dependency cache: when set, a machine that ran a successful `push` to
    /// this ref (`refs/heads/main`) is kept as the seed new machines clone from. Off
    /// by default. Pull request jobs only ever read it, because a job that could
    /// write it could poison every later build.
    pub cache_ref: Option<String>,
}

impl Limits {
    /// The silence and read values are runner-up's, from its `closedruns.go`.
    pub fn new(max_runners: usize, max_job: Secs) -> Self {
        Self {
            max_runners,
            boot_deadline: 240,
            spare_grace: 60,
            max_job,
            quiet_assigned: 600,
            recheck_assigned: 900,
            quiet_taken_back: 3600,
            recheck_taken_back: 3600,
            run_reads_per_pass: 10,
            run_reads_per_hour: 60,
            cache_ref: None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum JobState {
    Available,
    Assigned,
    TakenBack,
    Started,
    Completed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JobRow {
    pub request: RequestId,
    pub owner: String,
    pub repo: String,
    pub run: i64,
    pub state: JobState,
    pub result: Option<String>,
    /// Who ran it. Completion of a job with none is a take-back.
    pub runner: Option<String>,
    pub first_seen: Secs,
    pub heard_at: Secs,
    pub read_at: Option<Secs>,
    pub started_at: Option<Secs>,
    pub finished_at: Option<Secs>,
    /// How many times GitHub took this assignment back.
    pub taken_back: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum RunnerState {
    /// A machine is held for it. No registration exists.
    Reserved,
    /// The machine is booting, and its registration is on the way.
    Booting,
    /// GitHub knows it. It takes whichever job GitHub gives.
    Registered,
    Busy,
    /// Nothing more runs. The machine is still to go.
    Finished,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunnerRow {
    pub name: String,
    pub state: RunnerState,
    pub since: Secs,
    pub idle_since: Option<Secs>,
    pub request: Option<RequestId>,
    pub removing: bool,
    pub destroying: bool,
    /// The registration was handed over, so GitHub must be told it is gone.
    pub registered_with_github: bool,
    /// The ref a successful push of this repository ran on, if that is what it
    /// ran: its disk may become the seed if GitHub confirms the run.
    #[serde(default)]
    pub seed_ref: Option<String>,
    #[serde(default)]
    pub seed_run: Option<RunRef>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    /// Hold a machine, then report [`Ledger::runner_reserved`]. If placement refuses,
    /// report nothing: the ledger asks again on a later pass.
    ReserveRunner,
    /// Only after a reservation, so a job Hearth has no room for stays at GitHub.
    Acquire(Vec<RequestId>),
    /// Generate the registration, boot, and hand it over.
    Boot(String),
    /// Ask GitHub to remove an idle runner. A busy one keeps its job.
    RemoveRunner(String),
    /// Destroy the machine and its disk.
    DestroyMachine(String),
    /// If GitHub confirms this run was a push to the cache's branch, stop the machine
    /// and keep its disk as the seed, and report [`Ledger::seed_kept`]. Otherwise
    /// report [`Ledger::seed_failed`], and the machine is destroyed.
    KeepAsSeed(String, RunRef),
    /// Stop a job over its time limit. The only time Hearth ends a running job.
    StopOverTime(String),
    /// Read a workflow run GitHub has been quiet about.
    ReadRun(RunRef),
}

/// A workflow run, for asking GitHub about it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunRef {
    pub owner: String,
    pub repo: String,
    pub run: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Ledger {
    jobs: BTreeMap<RequestId, JobRow>,
    runners: BTreeMap<String, RunnerRow>,
    statistics: Option<Statistics>,
    last_applied: Option<MessageId>,
    run_reads: Vec<Secs>,
    /// Jobs already handed to the caller. A new session can redeliver a message
    /// about one, and a job's usage must not be recorded twice.
    done: BTreeMap<RequestId, Secs>,
    /// The machine new ones clone from, if the cache has one.
    #[serde(default)]
    seed: Option<String>,
    /// A seed replaced by a newer one, still to be destroyed.
    #[serde(default)]
    old_seeds: Vec<String>,
}

/// How long a finished job is remembered. Longer than any redelivery.
const DONE_KEPT: Secs = 86_400;

impl Ledger {
    pub fn jobs(&self) -> impl Iterator<Item = &JobRow> {
        self.jobs.values()
    }

    pub fn runners(&self) -> impl Iterator<Item = &RunnerRow> {
        self.runners.values()
    }

    pub fn statistics(&self) -> Option<Statistics> {
        self.statistics
    }

    /// A new session restarts GitHub's numbering, and its statistics are current.
    pub fn session_opened(&mut self, statistics: Option<Statistics>) {
        self.last_applied = None;
        if statistics.is_some() {
            self.statistics = statistics;
        }
        // Whatever was under way may have died with the last process: ask again.
        for runner in self.runners.values_mut() {
            runner.removing = false;
            runner.destroying = false;
        }
    }

    /// Records a message. Call it before acknowledging the message.
    pub fn apply(&mut self, message: &Message, now: Secs) {
        if self.last_applied.is_some_and(|last| message.id <= last) {
            return;
        }
        self.last_applied = Some(message.id);
        if message.statistics.is_some() {
            self.statistics = message.statistics;
        }
        for event in &message.events {
            self.apply_event(event, now);
        }
    }

    fn apply_event(&mut self, event: &JobEvent, now: Secs) {
        let request = match event {
            JobEvent::Available(job) | JobEvent::Assigned(job) => job.request_id,
            JobEvent::Started { job, .. } | JobEvent::Completed { job, .. } => job.request_id,
        };
        if self.done.contains_key(&request) {
            return;
        }
        match event {
            JobEvent::Available(job) => {
                let row = self.job(job, now);
                // A job offered again after a take-back is available again.
                if matches!(row.state, JobState::TakenBack | JobState::Available) {
                    row.state = JobState::Available;
                    row.heard_at = now;
                }
            }
            JobEvent::Assigned(job) => {
                let row = self.job(job, now);
                if row.state < JobState::Started {
                    row.state = JobState::Assigned;
                    row.heard_at = now;
                }
            }
            JobEvent::Started {
                job, runner_name, ..
            } => {
                let row = self.job(job, now);
                if row.state != JobState::Completed {
                    row.state = JobState::Started;
                    row.runner = Some(runner_name.clone());
                    row.started_at.get_or_insert(now);
                    row.heard_at = now;
                }
                if let Some(runner) = self.runners.get_mut(runner_name)
                    && !matches!(runner.state, RunnerState::Finished)
                {
                    runner.state = RunnerState::Busy;
                    runner.request = Some(job.request_id);
                    runner.since = now;
                    runner.idle_since = None;
                    runner.registered_with_github = true;
                }
            }
            JobEvent::Completed {
                job,
                result,
                runner_name,
                ..
            } => {
                let row = self.job(job, now);
                row.heard_at = now;
                let Some(runner_name) = runner_name else {
                    // No runner took it: GitHub took the assignment back. It may
                    // offer the job again, or the run may be over.
                    if row.state < JobState::Started {
                        row.state = JobState::TakenBack;
                        row.taken_back += 1;
                    }
                    return;
                };
                if row.state != JobState::Completed {
                    row.state = JobState::Completed;
                    row.result = Some(result.clone());
                    row.runner = Some(runner_name.clone());
                    row.finished_at = Some(now);
                }
                let seed_ref = pushed_ref(job, result);
                let seed_run = RunRef {
                    owner: job.owner.clone(),
                    repo: job.repository.clone(),
                    run: job.workflow_run_id,
                };
                if let Some(runner) = self.runners.get_mut(runner_name) {
                    runner.state = RunnerState::Finished;
                    runner.since = now;
                    runner.idle_since = None;
                    runner.seed_run = seed_ref.is_some().then_some(seed_run);
                    runner.seed_ref = seed_ref;
                }
            }
        }
    }

    fn job(&mut self, job: &Job, now: Secs) -> &mut JobRow {
        self.jobs.entry(job.request_id).or_insert_with(|| JobRow {
            request: job.request_id,
            owner: job.owner.clone(),
            repo: job.repository.clone(),
            run: job.workflow_run_id,
            state: JobState::Available,
            result: None,
            runner: None,
            first_seen: now,
            heard_at: now,
            read_at: None,
            started_at: None,
            finished_at: None,
            taken_back: 0,
        })
    }

    /// A machine is held for a new runner.
    pub fn runner_reserved(&mut self, name: &str, now: Secs) {
        self.runners.entry(name.to_string()).or_insert(RunnerRow {
            name: name.to_string(),
            state: RunnerState::Reserved,
            since: now,
            idle_since: Some(now),
            request: None,
            removing: false,
            destroying: false,
            registered_with_github: false,
            seed_ref: None,
            seed_run: None,
        });
    }

    /// The runner reported in: GitHub can now hand it a job.
    pub fn runner_registered(&mut self, name: &str, now: Secs) {
        if let Some(runner) = self.runners.get_mut(name)
            && matches!(runner.state, RunnerState::Reserved | RunnerState::Booting)
        {
            runner.state = RunnerState::Registered;
            runner.since = now;
            // Its spare time counts from here: it could not take a job before.
            runner.idle_since = Some(now);
            runner.registered_with_github = true;
        }
    }

    /// The boot failed. Destroy the machine. Any job GitHub assigned is taken back
    /// by GitHub in its own time, so the registration is not reused.
    pub fn boot_failed(&mut self, name: &str, now: Secs) {
        self.finish(name, now);
    }

    /// The machine stopped by itself: the runner exited.
    pub fn machine_stopped(&mut self, name: &str, now: Secs) {
        self.finish(name, now);
    }

    /// GitHub accepted the removal of an idle runner.
    pub fn runner_removed(&mut self, name: &str, now: Secs) {
        if let Some(runner) = self.runners.get_mut(name) {
            runner.registered_with_github = false;
            runner.removing = false;
        }
        self.finish(name, now);
    }

    /// GitHub says the runner is running a job, so it stays.
    pub fn runner_busy(&mut self, name: &str, now: Secs) {
        if let Some(runner) = self.runners.get_mut(name)
            && !matches!(runner.state, RunnerState::Finished)
        {
            runner.state = RunnerState::Busy;
            runner.removing = false;
            runner.idle_since = None;
            runner.since = now;
        }
    }

    pub fn machine_destroyed(&mut self, name: &str) {
        self.runners.remove(name);
        self.old_seeds.retain(|seed| seed != name);
    }

    /// The machine new ones should clone from.
    pub fn seed(&self) -> Option<&str> {
        self.seed.as_deref()
    }

    /// `name`'s disk is now the seed. The runner is done with it, and the previous
    /// seed goes.
    pub fn seed_kept(&mut self, name: &str) {
        if let Some(old) = self.seed.replace(name.to_string()) {
            self.old_seeds.push(old);
        }
        self.runners.remove(name);
    }

    /// Keeping failed. The machine is destroyed instead: a cache is only an
    /// optimization, and the old seed stays in force.
    pub fn seed_failed(&mut self, name: &str) {
        if let Some(runner) = self.runners.get_mut(name) {
            runner.seed_ref = None;
            runner.seed_run = None;
            runner.destroying = false;
        }
    }

    fn finish(&mut self, name: &str, now: Secs) {
        if let Some(runner) = self.runners.get_mut(name)
            && !matches!(runner.state, RunnerState::Finished)
        {
            runner.state = RunnerState::Finished;
            runner.since = now;
            runner.idle_since = None;
            runner.removing = false;
        }
    }

    /// What GitHub said about a workflow run we asked about. `completed` is false
    /// when it is open or GitHub did not answer: its jobs keep waiting.
    pub fn run_read(&mut self, run: i64, completed: bool, now: Secs) {
        let waiting = |state| {
            matches!(
                state,
                JobState::Available | JobState::Assigned | JobState::TakenBack | JobState::Started
            )
        };
        for row in self.jobs.values_mut().filter(|r| r.run == run) {
            if !waiting(row.state) {
                continue;
            }
            row.read_at = Some(now);
            if completed {
                row.state = JobState::Completed;
                row.result = Some("run closed".into());
                row.finished_at = Some(now);
            }
        }
    }

    /// Takes the finished jobs out, for the caller to record in the same
    /// transaction as the ledger. A job's usage is therefore recorded once.
    pub fn take_finished(&mut self) -> Vec<JobRow> {
        let done: Vec<RequestId> = self
            .jobs
            .values()
            .filter(|row| row.state == JobState::Completed)
            .map(|row| row.request)
            .collect();
        let rows: Vec<JobRow> = done
            .iter()
            .filter_map(|request| self.jobs.remove(request))
            .collect();
        for row in &rows {
            self.done
                .insert(row.request, row.finished_at.unwrap_or(row.heard_at));
        }
        rows
    }

    /// Puts back jobs from [`Ledger::take_finished`] that could not be stored.
    pub fn put_back(&mut self, rows: Vec<JobRow>) {
        for row in rows {
            self.done.remove(&row.request);
            self.jobs.insert(row.request, row);
        }
    }

    /// GitHub refused or did not answer a removal. It is asked again.
    pub fn remove_failed(&mut self, name: &str) {
        if let Some(runner) = self.runners.get_mut(name) {
            runner.removing = false;
        }
    }

    /// Destroying a machine failed. It is tried again.
    pub fn destroy_failed(&mut self, name: &str) {
        if let Some(runner) = self.runners.get_mut(name) {
            runner.destroying = false;
        }
    }

    /// Compares the machines that exist with the ledger, after any restart.
    /// Returns machines nothing here knows about, which the caller destroys: a
    /// crash can fall between creating one and recording it. A runner whose machine
    /// is gone is finished. `present` is every machine of this scale set by name,
    /// with whether it is running. A machine stopped by itself is finished too.
    pub fn machines_seen(&mut self, present: &BTreeMap<String, bool>, now: Secs) -> Vec<String> {
        let names: Vec<String> = self.runners.keys().cloned().collect();
        for name in names {
            match present.get(&name) {
                None => {
                    // Nothing is left to destroy.
                    self.finish(&name, now);
                    self.runners.remove(&name);
                }
                Some(false) => {
                    let booting = self
                        .runners
                        .get(&name)
                        .is_some_and(|r| matches!(r.state, RunnerState::Reserved));
                    if !booting {
                        self.finish(&name, now);
                    }
                }
                Some(true) => {}
            }
        }
        if self
            .seed
            .as_ref()
            .is_some_and(|seed| !present.contains_key(seed))
        {
            self.seed = None;
        }
        self.old_seeds.retain(|old| present.contains_key(old));
        present
            .keys()
            .filter(|name| {
                !self.runners.contains_key(*name)
                    && self.seed.as_deref() != Some(name.as_str())
                    && !self.old_seeds.contains(name)
            })
            .cloned()
            .collect()
    }

    /// Runners that are up, or coming up, and have no job.
    fn unbound(&self) -> usize {
        self.runners
            .values()
            .filter(|r| {
                matches!(
                    r.state,
                    RunnerState::Reserved | RunnerState::Booting | RunnerState::Registered
                ) && !r.removing
            })
            .count()
    }

    fn busy(&self) -> usize {
        self.runners
            .values()
            .filter(|r| r.state == RunnerState::Busy)
            .count()
    }

    /// What to do now. Each returned command stays wanted until reported done, so
    /// a crash between the two only repeats it. `Boot`, `RemoveRunner`, `ReadRun` and
    /// `DestroyMachine` are not repeated while marked as under way.
    pub fn next(&mut self, limits: &Limits, now: Secs) -> Vec<Command> {
        let mut commands = Vec::new();
        self.done
            .retain(|_, at| now.saturating_sub(*at) < DONE_KEPT);
        self.past_deadlines(limits, now, &mut commands);

        let available: Vec<RequestId> = {
            let mut rows: Vec<&JobRow> = self
                .jobs
                .values()
                .filter(|r| r.state == JobState::Available)
                .collect();
            rows.sort_by_key(|r| (r.first_seen, r.request));
            rows.iter().map(|r| r.request).collect()
        };

        // Assigned counts running jobs too, so take away those with a runner.
        let assigned = self
            .statistics
            .map_or(0, |s| usize::try_from(s.total_assigned_jobs).unwrap_or(0));
        let waiting_for_runner = assigned.saturating_sub(self.busy());
        let wanted_unbound = waiting_for_runner + available.len();

        let unbound = self.unbound();
        let live = unbound + self.busy();
        let room = limits.max_runners.saturating_sub(live);
        for _ in 0..wanted_unbound.saturating_sub(unbound).min(room) {
            commands.push(Command::ReserveRunner);
        }

        // Only runners nothing is waiting for can cover a new offer.
        let free = unbound.saturating_sub(waiting_for_runner);
        if free > 0 && !available.is_empty() {
            commands.push(Command::Acquire(available.into_iter().take(free).collect()));
        }

        self.boot_or_remove(wanted_unbound, limits, now, &mut commands);
        self.quiet_runs(limits, now, &mut commands);
        commands
    }

    fn past_deadlines(&mut self, limits: &Limits, now: Secs, commands: &mut Vec<Command>) {
        for runner in self.runners.values_mut() {
            match runner.state {
                RunnerState::Reserved | RunnerState::Booting
                    if now.saturating_sub(runner.since) >= limits.boot_deadline =>
                {
                    runner.state = RunnerState::Finished;
                    runner.since = now;
                    runner.idle_since = None;
                }
                RunnerState::Busy if now.saturating_sub(runner.since) >= limits.max_job => {
                    commands.push(Command::StopOverTime(runner.name.clone()));
                }
                _ => {}
            }
            if runner.state == RunnerState::Finished && !runner.destroying {
                runner.destroying = true;
                let keep = limits
                    .cache_ref
                    .as_ref()
                    .filter(|cache_ref| runner.seed_ref.as_ref() == Some(*cache_ref))
                    .and(runner.seed_run.clone());
                commands.push(match keep {
                    Some(run) => Command::KeepAsSeed(runner.name.clone(), run),
                    None => Command::DestroyMachine(runner.name.clone()),
                });
            }
        }
        for old in &self.old_seeds {
            commands.push(Command::DestroyMachine(old.clone()));
        }
    }

    fn boot_or_remove(
        &mut self,
        wanted_unbound: usize,
        limits: &Limits,
        now: Secs,
        commands: &mut Vec<Command>,
    ) {
        let mut keep = wanted_unbound;
        for runner in self.runners.values_mut() {
            match runner.state {
                RunnerState::Reserved => {
                    keep = keep.saturating_sub(1);
                    runner.state = RunnerState::Booting;
                    runner.since = now;
                    commands.push(Command::Boot(runner.name.clone()));
                }
                RunnerState::Booting => keep = keep.saturating_sub(1),
                RunnerState::Registered if !runner.removing => {
                    if keep > 0 {
                        keep -= 1;
                        runner.idle_since = Some(now);
                        continue;
                    }
                    let idle = runner.idle_since.unwrap_or(runner.since);
                    if now.saturating_sub(idle) >= limits.spare_grace {
                        runner.removing = true;
                        commands.push(Command::RemoveRunner(runner.name.clone()));
                    }
                }
                _ => {}
            }
        }
    }

    fn quiet_runs(&mut self, limits: &Limits, now: Secs, commands: &mut Vec<Command>) {
        self.run_reads.retain(|at| now.saturating_sub(*at) < 3600);
        let mut left = limits.run_reads_per_pass.min(
            limits
                .run_reads_per_hour
                .saturating_sub(self.run_reads.len()),
        );
        let mut asked = BTreeSet::new();
        let live: BTreeSet<&String> = self
            .runners
            .values()
            .filter(|r| r.state != RunnerState::Finished)
            .map(|r| &r.name)
            .collect();
        let mut rows: Vec<&mut JobRow> = self.jobs.values_mut().collect();
        rows.sort_by_key(|r| r.read_at.unwrap_or(r.heard_at));
        for row in rows {
            if left == 0 {
                break;
            }
            let (quiet, recheck) = match row.state {
                JobState::Assigned => (limits.quiet_assigned, limits.recheck_assigned),
                JobState::TakenBack => (limits.quiet_taken_back, limits.recheck_taken_back),
                // Started, and its runner is gone: the completion may never come.
                JobState::Started if row.runner.as_ref().is_none_or(|r| !live.contains(r)) => {
                    (limits.quiet_assigned, limits.recheck_assigned)
                }
                _ => continue,
            };
            let silent = now.saturating_sub(row.heard_at) >= quiet;
            let due = row
                .read_at
                .is_none_or(|at| now.saturating_sub(at) >= recheck);
            if silent && due {
                row.read_at = Some(now);
                if asked.insert(row.run) {
                    left -= 1;
                    self.run_reads.push(now);
                    commands.push(Command::ReadRun(RunRef {
                        owner: row.owner.clone(),
                        repo: row.repo.clone(),
                        run: row.run,
                    }));
                }
            }
        }
    }
}

/// The ref a job ran on, if it was a successful push of its own repository. The
/// workflow ref is `owner/repo/path@ref`. A ref may itself hold `@` (a branch can be
/// named `x@refs/heads/main`), so it is split at the first one and compared whole by
/// the caller. A reusable workflow's ref can name another branch than the push, which
/// is why GitHub is asked about the run before anything is kept.
fn pushed_ref(job: &Job, result: &str) -> Option<String> {
    if job.event_name != "push" || result != "succeeded" {
        return None;
    }
    let (path, git_ref) = job.workflow_ref.split_once('@')?;
    let own = format!("{}/{}/", job.owner, job.repository);
    (!job.owner.is_empty() && !job.repository.is_empty() && path.starts_with(&own))
        .then(|| git_ref.to_owned())
}

#[cfg(test)]
mod tests;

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

use crate::wire::{JobEvent, Message, MessageId, RequestId, Statistics};

/// Seconds, from any fixed origin. Passed in so tests control time.
pub type Secs = u64;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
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
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum JobState {
    Available,
    Assigned,
    TakenBack,
    Started,
    Completed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JobRow {
    pub request: RequestId,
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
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

#[derive(Debug, Clone, PartialEq, Eq)]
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
    /// Stop a job over its time limit. The only time Hearth ends a running job.
    StopOverTime(String),
    /// Read a workflow run GitHub has been quiet about.
    ReadRun(i64),
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Ledger {
    jobs: BTreeMap<RequestId, JobRow>,
    runners: BTreeMap<String, RunnerRow>,
    statistics: Option<Statistics>,
    last_applied: Option<MessageId>,
    run_reads: Vec<Secs>,
}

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
        match event {
            JobEvent::Available(job) => {
                let row = self.job(job.request_id, job.workflow_run_id, now);
                // A job offered again after a take-back is available again.
                if matches!(row.state, JobState::TakenBack | JobState::Available) {
                    row.state = JobState::Available;
                    row.heard_at = now;
                }
            }
            JobEvent::Assigned(job) => {
                let row = self.job(job.request_id, job.workflow_run_id, now);
                if row.state < JobState::Started {
                    row.state = JobState::Assigned;
                    row.heard_at = now;
                }
            }
            JobEvent::Started {
                job, runner_name, ..
            } => {
                let row = self.job(job.request_id, job.workflow_run_id, now);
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
                let row = self.job(job.request_id, job.workflow_run_id, now);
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
                if let Some(runner) = self.runners.get_mut(runner_name) {
                    runner.state = RunnerState::Finished;
                    runner.since = now;
                    runner.idle_since = None;
                }
            }
        }
    }

    fn job(&mut self, request: RequestId, run: i64, now: Secs) -> &mut JobRow {
        self.jobs.entry(request).or_insert(JobRow {
            request,
            run,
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
                JobState::Available | JobState::Assigned | JobState::TakenBack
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

    /// Forgets finished jobs older than `keep`, once the caller has persisted them.
    pub fn forget_finished(&mut self, older_than: Secs) {
        self.jobs.retain(|_, row| {
            row.state != JobState::Completed || row.finished_at.is_none_or(|at| at >= older_than)
        });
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
                commands.push(Command::DestroyMachine(runner.name.clone()));
            }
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
        let mut rows: Vec<&mut JobRow> = self.jobs.values_mut().collect();
        rows.sort_by_key(|r| r.read_at.unwrap_or(r.heard_at));
        for row in rows {
            if left == 0 {
                break;
            }
            let (quiet, recheck) = match row.state {
                JobState::Assigned => (limits.quiet_assigned, limits.recheck_assigned),
                JobState::TakenBack => (limits.quiet_taken_back, limits.recheck_taken_back),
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
                    commands.push(Command::ReadRun(row.run));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests;

//! Runs a scale set: the message loop and carrying out the ledger's commands.
//!
//! It is generic over GitHub, the store and the machines, so a test can crash and
//! restart it at any point with controlled time. `hearth-control` supplies Postgres
//! and Firecracker.
//!
//! The order is the plan's R-3: a message is stored, then acknowledged. A crash
//! between the two repeats it, and repeating it changes nothing.

use std::collections::BTreeMap;
use std::future::Future;
use std::time::Duration;

use crate::client::Client;
use crate::error::{ApiKind, Error, Result};
use crate::ledger::{Command, JobRow, Ledger, Limits, RunRef, Secs};
use crate::session::Session;
use crate::wire::{JitConfig, Message, MessageId, RequestId, ScaleSetId, Statistics};

/// The GitHub side, one session's worth.
pub trait GitHub {
    fn get_message(
        &self,
        last: Option<MessageId>,
        max_capacity: u32,
    ) -> impl Future<Output = Result<Option<Message>>> + Send;
    fn delete_message(&self, id: MessageId) -> impl Future<Output = Result<()>> + Send;
    fn acquire_jobs(
        &self,
        ids: &[RequestId],
    ) -> impl Future<Output = Result<Vec<RequestId>>> + Send;
    fn generate_jit_config(
        &self,
        runner_name: &str,
    ) -> impl Future<Output = Result<JitConfig>> + Send;
    /// Removes a runner by name. `Ok` also when GitHub no longer has it.
    fn remove_runner(&self, name: &str) -> impl Future<Output = Result<()>> + Send;
    fn run_completed(&self, run: &RunRef) -> impl Future<Output = Result<bool>> + Send;
    /// Whether this run was a push to `git_ref`, as GitHub records it.
    fn run_is_push_to(
        &self,
        run: &RunRef,
        git_ref: &str,
    ) -> impl Future<Output = Result<bool>> + Send;
}

/// Where the ledger lives. `save` is one transaction: the ledger and these
/// finished jobs together, so a job's usage is recorded exactly once.
pub trait Store {
    fn load(&self) -> impl Future<Output = Result<Ledger>> + Send;
    fn save(&self, ledger: &Ledger, finished: &[JobRow])
    -> impl Future<Output = Result<()>> + Send;
}

/// The machines of this scale set.
pub trait Machines {
    /// Holds a machine under `name`, cloned from `seed` if there is one. `false` means
    /// no room now, which is no error.
    fn reserve(&self, name: &str, seed: Option<&str>) -> impl Future<Output = Result<bool>> + Send;
    /// Stops the machine, keeping its disk to clone from.
    fn keep(&self, name: &str) -> impl Future<Output = Result<()>> + Send;
    /// Boots it and hands over the registration on the private channel.
    fn boot(&self, name: &str, jit: &JitConfig) -> impl Future<Output = Result<()>> + Send;
    /// Ends a job over its limit.
    fn stop(&self, name: &str) -> impl Future<Output = Result<()>> + Send;
    fn destroy(&self, name: &str) -> impl Future<Output = Result<()>> + Send;
    /// Every machine of this scale set by name, with whether it is running.
    fn list(&self) -> impl Future<Output = Result<BTreeMap<String, bool>>> + Send;
}

pub trait Clock {
    fn now(&self) -> Secs;
    /// A name no runner has used.
    fn new_runner_name(&self) -> String;
}

/// A failure the loop reports and carries on from. The driver has no logger.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Note {
    Failed { what: String, error: String },
    OverTime(String),
    OrphanDestroyed(String),
}

pub struct Driver<G, S, M, C> {
    github: G,
    store: S,
    machines: M,
    clock: C,
    limits: Limits,
    ledger: Ledger,
    last: Option<MessageId>,
}

impl<G: GitHub, S: Store, M: Machines, C: Clock> Driver<G, S, M, C> {
    /// Starts on a new session: loads what the last process left, and compares it
    /// with the machines that exist.
    pub async fn resume(
        github: G,
        store: S,
        machines: M,
        clock: C,
        limits: Limits,
        statistics: Option<Statistics>,
    ) -> Result<Self> {
        let mut ledger = store.load().await?;
        ledger.session_opened(statistics);
        let mut driver = Self {
            github,
            store,
            machines,
            clock,
            limits,
            ledger,
            last: None,
        };
        driver.save().await?;
        Ok(driver)
    }

    pub fn ledger(&self) -> &Ledger {
        &self.ledger
    }

    /// The last message acknowledged, to pass to the next poll.
    pub fn last(&self) -> Option<MessageId> {
        self.last
    }

    pub fn github(&self) -> &G {
        &self.github
    }

    pub fn machines(&self) -> &M {
        &self.machines
    }

    async fn save(&mut self) -> Result<()> {
        let finished = self.ledger.take_finished();
        match self.store.save(&self.ledger, &finished).await {
            Ok(()) => Ok(()),
            Err(error) => {
                // Not stored, so they must not be lost from memory either.
                self.ledger.put_back(finished);
                Err(error)
            }
        }
    }

    /// Waits for one message and handles it. Holds nothing across the wait.
    pub async fn poll(&mut self) -> Result<Vec<Note>> {
        let capacity = u32::try_from(self.limits.max_runners).unwrap_or(u32::MAX);
        let Some(message) = self.github.get_message(self.last, capacity).await? else {
            return self.act().await;
        };
        self.handle(&message).await
    }

    /// Stores a message, acknowledges it, and acts on what changed.
    pub async fn handle(&mut self, message: &Message) -> Result<Vec<Note>> {
        self.ledger.apply(message, self.clock.now());
        self.save().await?;
        self.github.delete_message(message.id).await?;
        self.last = Some(message.id);
        self.act().await
    }

    /// Compares with the machines, then carries out everything the ledger wants.
    /// A failed command is noted and asked for again on a later pass.
    pub async fn act(&mut self) -> Result<Vec<Note>> {
        let mut notes = Vec::new();
        let now = self.clock.now();
        let present = self.machines.list().await?;
        for orphan in self.ledger.machines_seen(&present, now) {
            match self.machines.destroy(&orphan).await {
                Ok(()) => notes.push(Note::OrphanDestroyed(orphan)),
                Err(e) => notes.push(failed(format!("destroy {orphan}"), &e)),
            }
        }
        for command in self.ledger.next(&self.limits, now) {
            self.run(command, now, &mut notes).await;
        }
        self.save().await?;
        Ok(notes)
    }

    async fn run(&mut self, command: Command, now: Secs, notes: &mut Vec<Note>) {
        match command {
            Command::ReserveRunner => {
                let name = self.clock.new_runner_name();
                let seed = self.ledger.seed().map(str::to_owned);
                match self.machines.reserve(&name, seed.as_deref()).await {
                    Ok(true) => self.ledger.runner_reserved(&name, now),
                    Ok(false) => {}
                    Err(e) => notes.push(failed(format!("reserve {name}"), &e)),
                }
            }
            Command::Acquire(ids) => {
                if let Err(e) = self.github.acquire_jobs(&ids).await {
                    notes.push(failed("acquire".into(), &e));
                }
            }
            Command::Boot(name) => {
                let booted = match self.github.generate_jit_config(&name).await {
                    Ok(jit) => self.machines.boot(&name, &jit).await,
                    Err(e) => Err(e),
                };
                match booted {
                    Ok(()) => self.ledger.runner_registered(&name, now),
                    Err(e) => {
                        notes.push(failed(format!("boot {name}"), &e));
                        // Its registration may exist at GitHub. Best effort: GitHub
                        // expires it otherwise.
                        let _ = self.github.remove_runner(&name).await;
                        self.ledger.boot_failed(&name, now);
                    }
                }
            }
            Command::RemoveRunner(name) => match self.github.remove_runner(&name).await {
                Ok(()) => self.ledger.runner_removed(&name, now),
                Err(e) if e.api_kind() == Some(ApiKind::JobStillRunning) => {
                    self.ledger.runner_busy(&name, now);
                }
                Err(e) => {
                    notes.push(failed(format!("remove {name}"), &e));
                    self.ledger.remove_failed(&name);
                }
            },
            Command::DestroyMachine(name) => match self.machines.destroy(&name).await {
                Ok(()) => self.ledger.machine_destroyed(&name),
                Err(e) => {
                    notes.push(failed(format!("destroy {name}"), &e));
                    self.ledger.destroy_failed(&name);
                }
            },
            Command::KeepAsSeed(name, run) => {
                let cache_ref = self.limits.cache_ref.clone().unwrap_or_default();
                let kept = match self.github.run_is_push_to(&run, &cache_ref).await {
                    Ok(true) => self.machines.keep(&name).await.map(|()| true),
                    Ok(false) => Ok(false),
                    Err(e) => Err(e),
                };
                match kept {
                    Ok(true) => self.ledger.seed_kept(&name),
                    Ok(false) => self.ledger.seed_failed(&name),
                    Err(e) => {
                        notes.push(failed(format!("keep {name} as the cache"), &e));
                        self.ledger.seed_failed(&name);
                    }
                }
            }
            Command::StopOverTime(name) => match self.machines.stop(&name).await {
                Ok(()) => {
                    notes.push(Note::OverTime(name.clone()));
                    self.ledger.machine_stopped(&name, now);
                }
                Err(e) => notes.push(failed(format!("stop {name}"), &e)),
            },
            Command::ReadRun(run) => match self.github.run_completed(&run).await {
                Ok(completed) => self.ledger.run_read(run.run, completed, now),
                Err(e) => {
                    notes.push(failed(format!("read run {}", run.run), &e));
                    self.ledger.run_read(run.run, false, now);
                }
            },
        }
    }
}

fn failed(what: String, error: &Error) -> Note {
    Note::Failed {
        what,
        error: error.to_string(),
    }
}

impl<T: GitHub + Send + Sync> GitHub for std::sync::Arc<T> {
    async fn get_message(
        &self,
        last: Option<MessageId>,
        max_capacity: u32,
    ) -> Result<Option<Message>> {
        (**self).get_message(last, max_capacity).await
    }

    async fn delete_message(&self, id: MessageId) -> Result<()> {
        (**self).delete_message(id).await
    }

    async fn acquire_jobs(&self, ids: &[RequestId]) -> Result<Vec<RequestId>> {
        (**self).acquire_jobs(ids).await
    }

    async fn generate_jit_config(&self, runner_name: &str) -> Result<JitConfig> {
        (**self).generate_jit_config(runner_name).await
    }

    async fn remove_runner(&self, name: &str) -> Result<()> {
        (**self).remove_runner(name).await
    }

    async fn run_completed(&self, run: &RunRef) -> Result<bool> {
        (**self).run_completed(run).await
    }

    async fn run_is_push_to(&self, run: &RunRef, git_ref: &str) -> Result<bool> {
        (**self).run_is_push_to(run, git_ref).await
    }
}

/// [`GitHub`] over the real client and one session.
#[derive(Debug)]
pub struct LiveGitHub {
    pub client: Client,
    pub session: Session,
    pub scale_set: ScaleSetId,
}

impl GitHub for LiveGitHub {
    async fn get_message(
        &self,
        last: Option<MessageId>,
        max_capacity: u32,
    ) -> Result<Option<Message>> {
        self.session.get_message(last, max_capacity).await
    }

    async fn delete_message(&self, id: MessageId) -> Result<()> {
        self.session.delete_message(id).await
    }

    async fn acquire_jobs(&self, ids: &[RequestId]) -> Result<Vec<RequestId>> {
        self.session.acquire_jobs(ids).await
    }

    async fn generate_jit_config(&self, runner_name: &str) -> Result<JitConfig> {
        self.client
            .generate_jit_config(self.scale_set, runner_name, "_work")
            .await
    }

    async fn remove_runner(&self, name: &str) -> Result<()> {
        match self.client.runner_by_name(name).await? {
            Some(runner) => match self.client.remove_runner(runner.id).await {
                Err(e) if e.api_kind() == Some(ApiKind::RunnerNotFound) => Ok(()),
                other => other,
            },
            None => Ok(()),
        }
    }

    async fn run_completed(&self, run: &RunRef) -> Result<bool> {
        self.client
            .run_completed(&run.owner, &run.repo, run.run)
            .await
    }

    async fn run_is_push_to(&self, run: &RunRef, git_ref: &str) -> Result<bool> {
        let Some(branch) = git_ref.strip_prefix("refs/heads/") else {
            return Ok(false);
        };
        self.client
            .run_is_push_to(&run.owner, &run.repo, run.run, branch)
            .await
    }
}

/// How long to wait before asking for a session another process holds.
pub const SESSION_CONFLICT_WAIT: Duration = Duration::from_secs(30);

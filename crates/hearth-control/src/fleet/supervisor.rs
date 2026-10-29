//! Owned dispatch/recovery tasks. Interrupted drivers remain uncertain, never replayed.
use super::recovery::RecoverableEnvironment;
use super::runtime::FleetRuntime;
use super::store::{Attempt, FleetStore};
use crate::{Error, Result, db::GenericClient, threads::Threads};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::watch;
use tokio::task::{Id, JoinError, JoinHandle, JoinSet};
use uuid::Uuid;

/// Replace only the external driver in tests; admission/leases stay in PostgreSQL.
#[async_trait::async_trait]
pub trait AttemptDriver: Send + Sync {
    async fn execute(&self, attempt: Attempt, cancelled: watch::Receiver<bool>) -> Result<()>;
    /// Persist lifecycle intent before effects; interruption is not remote join proof.
    async fn reconcile(&self, environment: RecoverableEnvironment) -> Result<()>;
}
struct RuntimeDriver {
    runtime: Arc<FleetRuntime>,
    threads: Threads,
}
#[async_trait::async_trait]
impl AttemptDriver for RuntimeDriver {
    async fn execute(&self, a: Attempt, c: watch::Receiver<bool>) -> Result<()> {
        self.runtime
            .execute_attempt(self.threads.clone(), a, c)
            .await
    }
    async fn reconcile(&self, e: RecoverableEnvironment) -> Result<()> {
        self.runtime.reconcile_environment(&self.threads, &e).await
    }
}
#[derive(Clone, Debug)]
pub struct SupervisorOptions {
    pub max_workers: usize,
    pub lease_secs: i32,
    pub tick_secs: u64,
    pub shutdown_grace_secs: u64,
    pub recovery_timeout_secs: u64,
}
impl Default for SupervisorOptions {
    fn default() -> Self {
        Self {
            max_workers: 4,
            lease_secs: 30,
            tick_secs: 1,
            shutdown_grace_secs: 10,
            recovery_timeout_secs: 120,
        }
    }
}
impl SupervisorOptions {
    fn validate(&self) -> Result<()> {
        if !(1..=32).contains(&self.max_workers)
            || !(3..=300).contains(&self.lease_secs)
            || !(1..=60).contains(&self.tick_secs)
            || !(1..=30).contains(&self.shutdown_grace_secs)
            || !(1..=600).contains(&self.recovery_timeout_secs)
        {
            return Err(Error::Invalid(
                "fleet supervision requires bounded capacity, leases, polling and shutdown".into(),
            ));
        }
        Ok(())
    }
}
#[must_use = "await shutdown() to join fleet supervision"]
pub struct FleetSupervisor {
    stop: watch::Sender<bool>,
    task: Option<JoinHandle<Result<()>>>,
}
impl FleetSupervisor {
    pub fn start(runtime: Arc<FleetRuntime>, threads: Threads) -> Result<Self> {
        let options = SupervisorOptions {
            max_workers: runtime.config.max_workers,
            lease_secs: runtime.config.lease_secs,
            tick_secs: runtime.config.tick_secs,
            ..SupervisorOptions::default()
        };
        Self::with_driver(
            runtime.store.clone(),
            Arc::new(RuntimeDriver { runtime, threads }),
            options,
        )
    }
    pub fn with_driver(
        store: FleetStore,
        driver: Arc<dyn AttemptDriver>,
        options: SupervisorOptions,
    ) -> Result<Self> {
        options.validate()?;
        let (stop, stopped) = watch::channel(false);
        let task = tokio::spawn(supervise(store, driver, options, stopped));
        Ok(Self {
            stop,
            task: Some(task),
        })
    }
    /// Signal stop without transferring ownership to an HTTP shutdown future.
    pub fn request_stop(&self) {
        let _ = self.stop.send(true);
    }
    /// Await all locally owned futures. Cancellation/timeout never proves remote stop.
    pub async fn shutdown(mut self) -> Result<()> {
        let _ = self.stop.send(true);
        // Keep the handle inside self while awaiting it. If this shutdown
        // future is itself cancelled, Drop must still abort the owned supervisor
        // rather than detach a handle already removed from the wrapper.
        let result = self.task.as_mut().expect("supervisor owns task").await;
        self.task.take();
        result.map_err(|e| Error::Internal(format!("fleet supervisor join: {e}")))?
    }
}
impl Drop for FleetSupervisor {
    fn drop(&mut self) {
        let _ = self.stop.send(true);
        if let Some(task) = self.task.take() {
            // Ungraceful drop is a crash. JoinSet aborts local drivers; durable leases
            // require reconciliation. Call shutdown for an awaitable graceful boundary.
            task.abort();
        }
    }
}
enum ActiveJob {
    Attempt(Attempt),
    Recovery(Uuid),
}
struct JobExit {
    error: Option<Error>,
}
struct DispatchState {
    active: HashMap<Id, ActiveJob>,
    recovery_cursor: usize,
}

async fn supervise(
    store: FleetStore,
    driver: Arc<dyn AttemptDriver>,
    options: SupervisorOptions,
    mut stopped: watch::Receiver<bool>,
) -> Result<()> {
    let holder = Uuid::new_v4();
    let mut jobs = JoinSet::new();
    let mut state = DispatchState {
        active: HashMap::new(),
        recovery_cursor: 0,
    };
    let mut tick = tokio::time::interval(Duration::from_secs(options.tick_secs));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    'supervision: loop {
        if *stopped.borrow() {
            break;
        }
        tokio::select! {
         _=wait_stop(&mut stopped)=>break,
         joined=jobs.join_next_with_id(),if !jobs.is_empty()=>{
          if let Some(joined)=joined{finished(&store,&mut state.active,joined).await;}
         }
         _=tick.tick()=>{
          // A blocked database tick must not prevent bounded shutdown.
          let dispatch_stopped=stopped.clone();
          let dispatch=dispatch_tick(&store,&driver,&options,holder,&dispatch_stopped,&mut jobs,&mut state);
          tokio::pin!(dispatch);
          tokio::select!{
           _=wait_stop(&mut stopped)=>break 'supervision,
           result=&mut dispatch=>if let Err(e)=result{eprintln!("hearth-control: fleet dispatch: {e}");},
           _=tokio::time::sleep(Duration::from_secs(30))=>eprintln!("hearth-control: fleet dispatch tick timed out; committed admissions retain leases"),
          }
         }
        }
    }
    let drain = async {
        while let Some(joined) = jobs.join_next_with_id().await {
            finished(&store, &mut state.active, joined).await;
        }
    };
    if tokio::time::timeout(Duration::from_secs(options.shutdown_grace_secs + 4), drain)
        .await
        .is_err()
    {
        let marks = state.active.values().filter_map(|j| match j {
            ActiveJob::Attempt(a) => Some(mark_unknown(
                &store,
                a,
                "supervisor shutdown could not join driver",
            )),
            ActiveJob::Recovery(_) => None,
        });
        futures_util::future::join_all(marks).await;
        jobs.abort_all();
        while jobs.join_next().await.is_some() {}
    }
    Ok(())
}
async fn dispatch_tick(
    store: &FleetStore,
    driver: &Arc<dyn AttemptDriver>,
    options: &SupervisorOptions,
    holder: Uuid,
    stopped: &watch::Receiver<bool>,
    jobs: &mut JoinSet<JobExit>,
    state: &mut DispatchState,
) -> Result<()> {
    let active = &mut state.active;
    let recovery_cursor = &mut state.recovery_cursor;
    store.sweep_expired().await?;
    // Cleanup creates no workers. Give it one separately bounded control slot
    // so stopped retained evidence or an unavailable provider cannot consume all
    // execution slots on every tick. PostgreSQL still enforces the configured
    // global count of actual admitted worker environments.
    let recovery_active = active
        .values()
        .any(|job| matches!(job, ActiveJob::Recovery(_)));
    if !recovery_active {
        let environments = store.recoverable_environments().await?;
        // A failed/no-op reconciliation must not select the same oldest
        // resource forever while other visible resources still need cleanup.
        for offset in 0..environments.len() {
            if *stopped.borrow() {
                break;
            }
            let index = (*recovery_cursor + offset) % environments.len();
            let environment = environments[index].clone();
            let id = environment.attempt.id;
            let owned = active.values().any(|job| match job {
                ActiveJob::Attempt(a) => a.id == id,
                ActiveJob::Recovery(a) => *a == id,
            });
            if owned {
                continue;
            }
            let handle = jobs.spawn(reconcile(
                driver.clone(),
                environment,
                stopped.clone(),
                options.recovery_timeout_secs,
                options.shutdown_grace_secs,
            ));
            active.insert(handle.id(), ActiveJob::Recovery(id));
            *recovery_cursor = (index + 1) % environments.len();
            break;
        }
    }
    if execution_count(active) >= options.max_workers || *stopped.borrow() {
        return Ok(());
    }
    for run in store.runnable_runs().await? {
        while execution_count(active) < options.max_workers && !*stopped.borrow() {
            let attempt = match store
                .claim_next_bounded(run, holder, options.lease_secs, options.max_workers as i32)
                .await?
            {
                Some(attempt) => attempt,
                // Nothing to admit: an approved park still needs integration,
                // and it holds no worker capacity because its environment is gone.
                None => match store
                    .claim_reviewed(run, holder, options.lease_secs)
                    .await?
                {
                    Some(attempt) => attempt,
                    None => break,
                },
            };
            let owned = attempt.clone();
            let handle = jobs.spawn(run_attempt(
                store.clone(),
                driver.clone(),
                attempt,
                options.clone(),
                stopped.clone(),
            ));
            active.insert(handle.id(), ActiveJob::Attempt(owned));
        }
        if execution_count(active) >= options.max_workers {
            break;
        }
    }
    Ok(())
}
fn execution_count(active: &HashMap<Id, ActiveJob>) -> usize {
    active
        .values()
        .filter(|job| matches!(job, ActiveJob::Attempt(_)))
        .count()
}
async fn run_attempt(
    store: FleetStore,
    driver: Arc<dyn AttemptDriver>,
    attempt: Attempt,
    options: SupervisorOptions,
    mut shutdown: watch::Receiver<bool>,
) -> JobExit {
    let timeout = match store.run_timeout(attempt.run).await {
        Ok(s) if s > 0 && s <= 86400 => s,
        _ => {
            mark_unknown(&store, &attempt, "attempt has no valid finite run timeout").await;
            return JobExit {
                error: Some(Error::Conflict("attempt has no valid run timeout".into())),
            };
        }
    };
    if *shutdown.borrow() {
        mark_unknown(
            &store,
            &attempt,
            "supervisor stopped before driver admission",
        )
        .await;
        return JobExit { error: None };
    }
    let (cancel, cancelled) = watch::channel(false);
    let execute = driver.execute(attempt.clone(), cancelled);
    tokio::pin!(execute);
    let every = Duration::from_secs((options.lease_secs as u64 / 3).max(1));
    let mut renew = tokio::time::interval_at(tokio::time::Instant::now() + every, every);
    renew.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let deadline = tokio::time::sleep(Duration::from_secs(timeout));
    tokio::pin!(deadline);
    let mut integrated = false;
    let why = 'execution: loop {
        tokio::select! {
         result=&mut execute=>return settle(&store,&attempt,result).await,
         _=wait_stop(&mut shutdown)=>break "supervisor shutdown requested",
         _=&mut deadline=>break "fleet attempt exceeded its finite run timeout",
         _=renew.tick(),if !integrated=>{
          let renewal = tokio::select! {
           // Renewal can wait on an authority lock the driver must release.
           result=&mut execute=>return settle(&store,&attempt,result).await,
           result=store.renew(&attempt,options.lease_secs)=>result,
           _=wait_stop(&mut shutdown)=>break 'execution "supervisor shutdown requested",
           _=&mut deadline=>break 'execution "fleet attempt exceeded its finite run timeout",
           _=tokio::time::sleep(every.min(Duration::from_secs(2)))=>Err(Error::Conflict("lease renewal could not be proven in time".into())),
          };
          if let Err(e)=renewal{
           // Publication can commit just before renewal. Preserve that success and
           // let bounded cleanup finish without rewriting terminal accounting.
           if attempt_state(&store,&attempt).await.as_deref()==Ok("integrated"){integrated=true;}
           else{eprintln!("hearth-control: fleet attempt {} lease lost: {e}",attempt.id);break "fleet attempt lost lease or current execution authority";}
          }
         }
        }
    };
    let _ = cancel.send(true);
    match tokio::time::timeout(
        Duration::from_secs(options.shutdown_grace_secs),
        &mut execute,
    )
    .await
    {
        Ok(result) => {
            if attempt_state(&store, &attempt).await.as_deref() == Ok("integrated") {
                return JobExit {
                    error: result.err(),
                };
            }
            mark_unknown(&store, &attempt, why).await;
            JobExit {
                error: result.err().or(Some(Error::Conflict(why.into()))),
            }
        }
        Err(_) => {
            mark_unknown(&store, &attempt, why).await;
            // Drop this owned driver future after its cancellation grace. This is
            // local joining only; it establishes nothing about remote descendants.
            JobExit {
                error: Some(Error::Conflict(format!(
                    "{why}; driver cleanup remains uncertain"
                ))),
            }
        }
    }
}
async fn settle(store: &FleetStore, attempt: &Attempt, result: Result<()>) -> JobExit {
    if attempt_state(store, attempt).await.as_deref() == Ok("integrated") {
        return JobExit {
            error: result.err(),
        };
    }
    let why = match &result {
        Ok(()) => "driver returned without durable verified integration".into(),
        Err(e) => format!("driver stopped before integration: {e}"),
    };
    mark_unknown(store, attempt, &why).await;
    JobExit {
        error: result.err().or(Some(Error::Conflict(why))),
    }
}
async fn reconcile(
    driver: Arc<dyn AttemptDriver>,
    environment: RecoverableEnvironment,
    mut shutdown: watch::Receiver<bool>,
    seconds: u64,
    grace_secs: u64,
) -> JobExit {
    let execute = driver.reconcile(environment);
    tokio::pin!(execute);
    let why = tokio::select! {
        result=&mut execute => return JobExit { error: result.err() },
        _=wait_stop(&mut shutdown) => "recovery interrupted by shutdown",
        _=tokio::time::sleep(Duration::from_secs(seconds)) => "recovery timed out",
    };
    // A lifecycle request already in flight may finish during bounded shutdown.
    // Otherwise drop its owned future, retaining the durable operation intent.
    let error = match tokio::time::timeout(Duration::from_secs(grace_secs), &mut execute).await {
        Ok(result) => result.err(),
        Err(_) => Some(Error::Conflict(format!(
            "{why}; retained lifecycle intent requires reconciliation"
        ))),
    };
    JobExit { error }
}
async fn finished(
    store: &FleetStore,
    active: &mut HashMap<Id, ActiveJob>,
    joined: std::result::Result<(Id, JobExit), JoinError>,
) {
    match joined {
        Ok((id, exit)) => {
            active.remove(&id);
            if let Some(e) = exit.error {
                eprintln!("hearth-control: fleet job: {e}");
            }
        }
        Err(e) => {
            if let Some(ActiveJob::Attempt(a)) = active.remove(&e.id()) {
                mark_unknown(
                    store,
                    &a,
                    "driver task panicked or was aborted before durable completion",
                )
                .await;
            }
            eprintln!("hearth-control: fleet job join: {e}");
        }
    }
}
async fn attempt_state(store: &FleetStore, a: &Attempt) -> Result<String> {
    tokio::time::timeout(Duration::from_secs(1), async {
        let c = store.pool.get().await?;
        let row = c
            .query_opt(
                "SELECT state FROM fleet_attempts WHERE id=$1 AND epoch=$2 AND holder=$3",
                &[&a.id, &a.epoch, &a.holder],
            )
            .await?
            .ok_or_else(|| Error::Conflict("attempt identity disappeared".into()))?;
        Ok(row.get(0))
    })
    .await
    .map_err(|_| {
        Error::Conflict("attempt outcome lookup timed out; outcome remains unknown".into())
    })?
}
async fn mark_unknown(store: &FleetStore, a: &Attempt, why: &str) {
    match tokio::time::timeout(Duration::from_secs(2), store.mark_uncertain(a, why)).await {
        Ok(Ok(())) => {}
        Ok(Err(e)) => eprintln!(
            "hearth-control: fleet attempt {} uncertainty record failed: {e}; lease expiry remains authoritative",
            a.id
        ),
        Err(_) => eprintln!(
            "hearth-control: fleet attempt {} uncertainty record timed out; lease expiry remains authoritative",
            a.id
        ),
    }
}
async fn wait_stop(stopped: &mut watch::Receiver<bool>) {
    loop {
        let stop = *stopped.borrow();
        if stop || stopped.changed().await.is_err() {
            return;
        }
    }
}

//! The driver under failure, with fakes for all three sides and controlled time.
//! Each test is one of the plan's lifecycle cases. "Crash" means the driver is
//! dropped, and the only things that survive are the store and the machines.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use hearth_actions::driver::{Clock, Driver, GitHub, Machines, Note, Store};
use hearth_actions::ledger::{JobRow, JobState, Ledger, Limits, RunRef, RunnerState, Secs};
use hearth_actions::{
    ApiError, ApiKind, Error, JitConfig, Job, JobEvent, Message, MessageId, RequestId, Result,
    RunnerId, RunnerRef, Secret, Statistics,
};

#[derive(Default)]
struct World {
    stored: Mutex<Option<String>>,
    usage: Mutex<Vec<JobRow>>,
    save_fails: Mutex<bool>,
    machines: Mutex<BTreeMap<String, bool>>,
    no_room: Mutex<bool>,
    boot_fails: Mutex<bool>,
    destroy_fails: Mutex<bool>,
    deleted: Mutex<Vec<MessageId>>,
    delete_fails: Mutex<bool>,
    acquired: Mutex<Vec<RequestId>>,
    registrations: Mutex<Vec<String>>,
    removed: Mutex<Vec<String>>,
    remove_answer: Mutex<Option<ApiKind>>,
    runs_completed: Mutex<BTreeMap<i64, bool>>,
    runs_read: Mutex<Vec<i64>>,
    stopped: Mutex<Vec<String>>,
    not_a_push: Mutex<bool>,
    cloned_from: Mutex<Vec<(String, Option<String>)>>,
    now: AtomicU64,
    names: AtomicU64,
}

#[derive(Clone)]
struct Fake(Arc<World>);

fn api_error(kind: ApiKind) -> Error {
    Error::Api(Box::new(ApiError {
        method: "DELETE".into(),
        url: "http://fake".into(),
        status: 400,
        kind,
        activity_id: None,
        github_request_id: None,
        message: "fake".into(),
    }))
}

impl GitHub for Fake {
    async fn get_message(&self, _: Option<MessageId>, _: u32) -> Result<Option<Message>> {
        Ok(None)
    }
    async fn delete_message(&self, id: MessageId) -> Result<()> {
        if *self.0.delete_fails.lock().unwrap() {
            return Err(api_error(ApiKind::Other));
        }
        self.0.deleted.lock().unwrap().push(id);
        Ok(())
    }
    async fn acquire_jobs(&self, ids: &[RequestId]) -> Result<Vec<RequestId>> {
        self.0.acquired.lock().unwrap().extend_from_slice(ids);
        Ok(ids.to_vec())
    }
    async fn generate_jit_config(&self, name: &str) -> Result<JitConfig> {
        self.0.registrations.lock().unwrap().push(name.to_string());
        Ok(serde_json_jit(name))
    }
    async fn remove_runner(&self, name: &str) -> Result<()> {
        if let Some(kind) = *self.0.remove_answer.lock().unwrap() {
            return Err(api_error(kind));
        }
        self.0.removed.lock().unwrap().push(name.to_string());
        Ok(())
    }
    async fn run_is_push_to(&self, _: &RunRef, _: &str) -> Result<bool> {
        Ok(!*self.0.not_a_push.lock().unwrap())
    }
    async fn run_completed(&self, run: &RunRef) -> Result<bool> {
        self.0.runs_read.lock().unwrap().push(run.run);
        Ok(*self
            .0
            .runs_completed
            .lock()
            .unwrap()
            .get(&run.run)
            .unwrap_or(&false))
    }
}

fn serde_json_jit(name: &str) -> JitConfig {
    JitConfig {
        runner: RunnerRef {
            id: RunnerId(1),
            name: name.to_string(),
            scale_set: None,
        },
        encoded: Secret::new("fake-jit"),
    }
}

impl Store for Fake {
    async fn load(&self) -> Result<Ledger> {
        Ok(match &*self.0.stored.lock().unwrap() {
            Some(text) => serde_json::from_str(text).unwrap(),
            None => Ledger::default(),
        })
    }
    async fn save(&self, ledger: &Ledger, finished: &[JobRow]) -> Result<()> {
        if *self.0.save_fails.lock().unwrap() {
            return Err(Error::Invalid("the store is down".into()));
        }
        *self.0.stored.lock().unwrap() = Some(serde_json::to_string(ledger).unwrap());
        self.0.usage.lock().unwrap().extend_from_slice(finished);
        Ok(())
    }
}

impl Machines for Fake {
    async fn reserve(&self, name: &str, seed: Option<&str>) -> Result<bool> {
        if *self.0.no_room.lock().unwrap() {
            return Ok(false);
        }
        self.0
            .cloned_from
            .lock()
            .unwrap()
            .push((name.to_string(), seed.map(str::to_owned)));
        self.0
            .machines
            .lock()
            .unwrap()
            .insert(name.to_string(), true);
        Ok(true)
    }
    async fn keep(&self, name: &str) -> Result<()> {
        self.0
            .machines
            .lock()
            .unwrap()
            .insert(name.to_string(), false);
        Ok(())
    }
    async fn boot(&self, _: &str, _: &JitConfig) -> Result<()> {
        if *self.0.boot_fails.lock().unwrap() {
            return Err(Error::Invalid("no boot".into()));
        }
        Ok(())
    }
    async fn stop(&self, name: &str) -> Result<()> {
        self.0.stopped.lock().unwrap().push(name.to_string());
        Ok(())
    }
    async fn destroy(&self, name: &str) -> Result<()> {
        if *self.0.destroy_fails.lock().unwrap() {
            return Err(Error::Invalid("no destroy".into()));
        }
        self.0.machines.lock().unwrap().remove(name);
        Ok(())
    }
    async fn list(&self) -> Result<BTreeMap<String, bool>> {
        Ok(self.0.machines.lock().unwrap().clone())
    }
}

impl Clock for Fake {
    fn now(&self) -> Secs {
        self.0.now.load(Ordering::SeqCst)
    }
    fn new_runner_name(&self) -> String {
        format!("r{}", self.0.names.fetch_add(1, Ordering::SeqCst) + 1)
    }
}

impl Fake {
    fn new() -> Self {
        Self(Arc::default())
    }
    fn at(&self, now: Secs) {
        self.0.now.store(now, Ordering::SeqCst);
    }
    async fn start(&self) -> Driver<Fake, Fake, Fake, Fake> {
        Driver::resume(
            self.clone(),
            self.clone(),
            self.clone(),
            self.clone(),
            Limits::new(2, 3600),
            None,
        )
        .await
        .unwrap()
    }
    fn machine_names(&self) -> Vec<String> {
        self.0.machines.lock().unwrap().keys().cloned().collect()
    }
}

fn job(request: i64) -> Job {
    Job {
        request_id: RequestId(request),
        repository: "app".into(),
        owner: "acme".into(),
        job_id: format!("j{request}"),
        workflow_ref: "acme/app/.github/workflows/ci.yml@refs/heads/main".into(),
        display_name: "build".into(),
        workflow_run_id: request,
        event_name: "push".into(),
        labels: vec!["hearth".into()],
        queue_time: None,
    }
}

fn message(id: i64, assigned: i64, events: Vec<JobEvent>) -> Message {
    Message {
        id: MessageId(id),
        statistics: Some(Statistics {
            total_assigned_jobs: assigned,
            ..Statistics::default()
        }),
        events,
        unknown_events: 0,
    }
}

fn started(request: i64, runner: &str) -> JobEvent {
    JobEvent::Started {
        job: job(request),
        runner_id: RunnerId(1),
        runner_name: runner.to_string(),
    }
}

fn finished(request: i64, runner: &str) -> JobEvent {
    JobEvent::Completed {
        job: job(request),
        result: "succeeded".into(),
        runner_id: Some(RunnerId(1)),
        runner_name: Some(runner.to_string()),
    }
}

#[tokio::test]
async fn one_job_from_offer_to_a_destroyed_machine() {
    let world = Fake::new();
    let mut driver = world.start().await;

    world.at(1);
    driver
        .handle(&message(1, 0, vec![JobEvent::Available(job(9))]))
        .await
        .unwrap();
    assert_eq!(world.machine_names(), ["r1"], "a machine is held first");
    assert!(
        world.0.acquired.lock().unwrap().is_empty(),
        "held, not yet acquired"
    );

    world.at(2);
    driver.act().await.unwrap();
    assert_eq!(*world.0.acquired.lock().unwrap(), [RequestId(9)]);
    assert_eq!(*world.0.registrations.lock().unwrap(), ["r1"]);

    world.at(3);
    driver
        .handle(&message(2, 1, vec![started(9, "r1")]))
        .await
        .unwrap();
    world.at(10);
    driver
        .handle(&message(3, 0, vec![finished(9, "r1")]))
        .await
        .unwrap();

    assert!(world.machine_names().is_empty(), "the machine is gone");
    let usage = world.0.usage.lock().unwrap();
    assert_eq!(usage.len(), 1, "one usage row");
    assert_eq!(
        (usage[0].started_at, usage[0].finished_at),
        (Some(3), Some(10))
    );
}

#[tokio::test]
async fn a_message_is_stored_before_it_is_acknowledged() {
    let world = Fake::new();
    let mut driver = world.start().await;
    *world.0.save_fails.lock().unwrap() = true;

    let result = driver
        .handle(&message(1, 0, vec![JobEvent::Available(job(9))]))
        .await;

    assert!(result.is_err());
    assert!(
        world.0.deleted.lock().unwrap().is_empty(),
        "not stored, so not acknowledged"
    );
}

#[tokio::test]
async fn a_crash_before_the_acknowledgement_repeats_the_message_harmlessly() {
    let world = Fake::new();
    let mut driver = world.start().await;
    *world.0.delete_fails.lock().unwrap() = true;
    let offer = message(1, 0, vec![JobEvent::Available(job(9))]);
    assert!(driver.handle(&offer).await.is_err());
    drop(driver);

    *world.0.delete_fails.lock().unwrap() = false;
    let mut driver = world.start().await;
    driver.handle(&offer).await.unwrap();
    driver.act().await.unwrap();

    assert_eq!(driver.ledger().jobs().count(), 1);
    assert_eq!(world.machine_names(), ["r1"], "not a second machine");
}

#[tokio::test]
async fn usage_is_recorded_once_across_a_crash() {
    let world = Fake::new();
    let mut driver = world.start().await;
    *world.0.delete_fails.lock().unwrap() = true;
    let done = message(1, 0, vec![finished(9, "r1")]);
    assert!(driver.handle(&done).await.is_err());
    drop(driver);

    *world.0.delete_fails.lock().unwrap() = false;
    let mut driver = world.start().await;
    // The redelivered completion arrives after the row was taken and stored.
    driver.handle(&done).await.unwrap();

    let rows = world.0.usage.lock().unwrap().len();
    assert_eq!(rows, 1, "the repeat of a stored message records nothing");
}

#[tokio::test]
async fn a_finished_job_survives_a_failed_save() {
    let world = Fake::new();
    let mut driver = world.start().await;
    *world.0.save_fails.lock().unwrap() = true;
    assert!(
        driver
            .handle(&message(1, 0, vec![finished(9, "r1")]))
            .await
            .is_err()
    );

    *world.0.save_fails.lock().unwrap() = false;
    driver.act().await.unwrap();

    assert_eq!(world.0.usage.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn no_room_leaves_the_job_at_github() {
    let world = Fake::new();
    *world.0.no_room.lock().unwrap() = true;
    let mut driver = world.start().await;

    driver
        .handle(&message(1, 0, vec![JobEvent::Available(job(9))]))
        .await
        .unwrap();
    driver.act().await.unwrap();

    assert!(world.0.acquired.lock().unwrap().is_empty());
    assert_eq!(
        driver.ledger().jobs().next().unwrap().state,
        JobState::Available
    );
}

#[tokio::test]
async fn a_failed_boot_destroys_the_machine_and_registers_again_later() {
    let world = Fake::new();
    let mut driver = world.start().await;
    *world.0.boot_fails.lock().unwrap() = true;
    driver.handle(&message(1, 1, vec![])).await.unwrap();
    let notes = driver.act().await.unwrap();
    assert!(
        notes
            .iter()
            .any(|n| matches!(n, Note::Failed { what, .. } if what == "boot r1")),
        "{notes:?}"
    );

    driver.act().await.unwrap();
    assert!(
        !world.machine_names().contains(&"r1".to_string()),
        "the failed machine is gone"
    );

    *world.0.boot_fails.lock().unwrap() = false;
    driver.act().await.unwrap();
    driver.act().await.unwrap();
    let registrations = world.0.registrations.lock().unwrap();
    assert_eq!(
        registrations.iter().filter(|n| *n == "r1").count(),
        1,
        "one try per registration"
    );
    assert!(
        registrations.len() >= 2,
        "a new runner gets a new registration: {registrations:?}"
    );
}

#[tokio::test]
async fn a_machine_left_by_a_crash_is_destroyed() {
    let world = Fake::new();
    world
        .0
        .machines
        .lock()
        .unwrap()
        .insert("stray".into(), true);
    let mut driver = world.start().await;

    let notes = driver.act().await.unwrap();

    assert!(
        notes.contains(&Note::OrphanDestroyed("stray".into())),
        "{notes:?}"
    );
    assert!(world.machine_names().is_empty());
}

#[tokio::test]
async fn a_busy_runner_survives_a_restart_with_its_machine() {
    let world = Fake::new();
    let mut driver = world.start().await;
    driver.handle(&message(1, 1, vec![])).await.unwrap();
    driver.act().await.unwrap();
    driver
        .handle(&message(2, 1, vec![started(9, "r1")]))
        .await
        .unwrap();
    drop(driver);

    world.at(100);
    let mut driver = world.start().await;
    driver.act().await.unwrap();

    assert_eq!(world.machine_names(), ["r1"]);
    assert_eq!(
        driver.ledger().runners().next().unwrap().state,
        RunnerState::Busy
    );
}

#[tokio::test]
async fn a_runner_github_says_is_busy_is_not_removed() {
    let world = Fake::new();
    let mut driver = world.start().await;
    driver.handle(&message(1, 1, vec![])).await.unwrap();
    driver.act().await.unwrap();
    driver.handle(&message(2, 0, vec![])).await.unwrap();

    *world.0.remove_answer.lock().unwrap() = Some(ApiKind::JobStillRunning);
    world.at(1000);
    driver.act().await.unwrap();

    assert_eq!(world.machine_names(), ["r1"]);
    assert_eq!(
        driver.ledger().runners().next().unwrap().state,
        RunnerState::Busy
    );
}

#[tokio::test]
async fn a_failed_destroy_is_tried_again() {
    let world = Fake::new();
    let mut driver = world.start().await;
    driver.handle(&message(1, 1, vec![])).await.unwrap();
    driver.act().await.unwrap();
    *world.0.destroy_fails.lock().unwrap() = true;
    driver
        .handle(&message(2, 0, vec![started(9, "r1"), finished(9, "r1")]))
        .await
        .unwrap();
    assert_eq!(world.machine_names(), ["r1"]);

    *world.0.destroy_fails.lock().unwrap() = false;
    driver.act().await.unwrap();

    assert!(world.machine_names().is_empty());
}

#[tokio::test]
async fn a_quiet_job_whose_run_closed_is_forgotten() {
    let world = Fake::new();
    let mut driver = world.start().await;
    *world.0.no_room.lock().unwrap() = true;
    driver
        .handle(&message(1, 1, vec![JobEvent::Assigned(job(77))]))
        .await
        .unwrap();
    world.0.runs_completed.lock().unwrap().insert(77, true);

    world.at(601);
    driver.act().await.unwrap();

    assert_eq!(*world.0.runs_read.lock().unwrap(), [77]);
    assert_eq!(driver.ledger().jobs().count(), 0);
    assert_eq!(world.0.usage.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn the_next_machine_clones_the_seed_a_trusted_job_left() {
    let world = Fake::new();
    let mut limits = Limits::new(2, 3600);
    limits.cache_ref = Some("refs/heads/main".into());
    let mut driver = Driver::resume(
        world.clone(),
        world.clone(),
        world.clone(),
        world.clone(),
        limits,
        None,
    )
    .await
    .unwrap();
    driver.handle(&message(1, 1, vec![])).await.unwrap();
    driver.act().await.unwrap();
    driver
        .handle(&message(2, 0, vec![started(9, "r1"), finished(9, "r1")]))
        .await
        .unwrap();
    assert_eq!(driver.ledger().seed(), Some("r1"));
    assert_eq!(world.machine_names(), ["r1"], "its disk is kept");

    driver.handle(&message(3, 1, vec![])).await.unwrap();

    let clones = world.0.cloned_from.lock().unwrap();
    assert_eq!(
        clones.last().unwrap(),
        &("r2".to_string(), Some("r1".to_string()))
    );
}

#[tokio::test]
async fn a_run_github_says_was_no_such_push_never_becomes_the_seed() {
    let world = Fake::new();
    *world.0.not_a_push.lock().unwrap() = true;
    let mut limits = Limits::new(2, 3600);
    limits.cache_ref = Some("refs/heads/main".into());
    let mut driver = Driver::resume(
        world.clone(),
        world.clone(),
        world.clone(),
        world.clone(),
        limits,
        None,
    )
    .await
    .unwrap();
    driver.handle(&message(1, 1, vec![])).await.unwrap();
    driver.act().await.unwrap();
    driver
        .handle(&message(2, 0, vec![started(9, "r1"), finished(9, "r1")]))
        .await
        .unwrap();
    driver.act().await.unwrap();

    assert_eq!(driver.ledger().seed(), None);
    assert!(
        !world.machine_names().contains(&"r1".to_string()),
        "it is destroyed"
    );
}

#[tokio::test]
async fn a_job_over_its_limit_is_stopped_and_its_machine_destroyed() {
    let world = Fake::new();
    let mut driver = world.start().await;
    driver.handle(&message(1, 1, vec![])).await.unwrap();
    driver.act().await.unwrap();
    driver
        .handle(&message(2, 1, vec![started(9, "r1")]))
        .await
        .unwrap();

    world.at(3600);
    let notes = driver.act().await.unwrap();
    assert!(notes.contains(&Note::OverTime("r1".into())), "{notes:?}");
    assert_eq!(*world.0.stopped.lock().unwrap(), ["r1"]);

    driver.act().await.unwrap();
    // GitHub still counts the job until it says otherwise, so a new runner may come.
    assert!(!world.machine_names().contains(&"r1".to_string()));
}

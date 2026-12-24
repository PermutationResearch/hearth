//! Native client ownership behavior through real PostgreSQL and the external host seam.
use crate::common;

use common::World;
use hearth_control::fleet::heartbox::{
    HeartboxClient, HeartboxConfig, HeartboxCreate, HeartboxExecution, HeartboxHost, Ownership,
};
use hearth_control::fleet::store::{Attempt, FleetStore, NewFleet};
use hearth_control::principal::Principal;
use hearth_control::registry::Machine;
use hearth_control::service::NewMachine;
use hearth_control::sshexec::Output;
use hearth_control::tasks::{self, Actor, NewTask, Scope};
use hearth_control::{Error, Result};
use std::sync::{Arc, Mutex};
use tokio::sync::watch;
use uuid::Uuid;

struct Fixture {
    world: World,
    canonical: Uuid,
    attempt: Attempt,
    run: Uuid,
    store: FleetStore,
    client: HeartboxClient,
    config: HeartboxConfig,
}
impl Fixture {
    async fn new() -> Self {
        let world = World::new().await;
        let canonical = world
            .control
            .create_machine(
                &world.alice,
                "acme",
                &NewMachine {
                    name: "canonical".into(),
                    image: "ubuntu".into(),
                    vcpus: 1,
                    mem_mib: 128,
                    disk_gib: None,
                    region: None,
                },
            )
            .await
            .unwrap();
        let user = world.alice.user_id().unwrap();
        let thread = Uuid::new_v4();
        let mut c = world.db.connect().await;
        c.execute("INSERT INTO threads(id,team_id,machine_id,started_by,title,model,profile_digest,workdir) VALUES($1,$2,$3,$4,'Coordinate','fixture','fixture','/home/alice/repo')", &[&thread,&world.team.id,&canonical.id,&user]).await.unwrap();
        let store = FleetStore::new(world.db.pool.clone());
        let run = store
            .create(
                &world.alice,
                NewFleet {
                    coordinator: thread,
                    repo: "/home/alice/repo".into(),
                    target_ref: "refs/heads/main".into(),
                    verify: vec!["true".into()],
                    max_parallel: 2,
                    max_attempts: 2,
                    timeout_secs: 300,
                },
            )
            .await
            .unwrap();
        let tx = c.transaction().await.unwrap();
        let task = tasks::add(
            &tx,
            Scope {
                team: world.team.id,
                machine: canonical.id,
            },
            Actor::Person(user),
            NewTask {
                title: "Native worker ownership",
                detail: "",
                blocked_by: &[],
                parent: None,
            },
        )
        .await
        .unwrap();
        tx.commit().await.unwrap();
        store
            .enqueue(&world.alice, run, task, vec!["src".into()])
            .await
            .unwrap();
        let attempt = store
            .claim_next(run, Uuid::new_v4(), 300)
            .await
            .unwrap()
            .expect("a native worker attempt is admitted");
        let owner = Ownership {
            attempt: attempt.id,
            epoch: attempt.epoch,
        };
        store
            .reserve_environment(&attempt, "heartbox", &owner.name())
            .await
            .unwrap();
        store
            .record_create_job(&attempt, &attempt.id.to_string())
            .await
            .unwrap();
        let config = HeartboxConfig {
            image: "ubuntu".into(),
            vcpus: 2,
            mem_mib: 256,
            disk_gib: Some(4),
            region: Some("local".into()),
        };
        let client = HeartboxClient::new(world.db.pool.clone(), config.clone()).unwrap();
        drop(c);
        Self {
            world,
            canonical: canonical.id,
            attempt,
            run,
            store,
            client,
            config,
        }
    }
    fn owner(&self) -> Ownership {
        Ownership {
            attempt: self.attempt.id,
            epoch: self.attempt.epoch,
        }
    }
    fn machine(&self) -> Machine {
        Machine {
            id: self.attempt.id,
            team_id: self.world.team.id,
            name: self.owner().name(),
            host_id: Uuid::new_v4(),
            host_machine_name: format!("m-{}", self.attempt.id.simple()),
            image: self.config.image.clone(),
            vcpus: i32::from(self.config.vcpus),
            mem_mib: self.config.mem_mib as i32,
            disk_gib: self.config.disk_gib.map(|n| n as i32),
            state: "running".into(),
            last_stop: None,
            guest_ip: None,
            guest_host_key: None,
            idle_stop_minutes: 30,
            cloned_from: None,
            trial_of: None,
        }
    }
    fn attach(&self, host: Arc<NativeHost>) {
        let host: Arc<dyn HeartboxHost> = host;
        self.client.attach(Arc::downgrade(&host)).unwrap();
    }
    async fn close(self) {
        self.world.db.drop_db().await;
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Effect {
    Create(Uuid),
    Observe(Uuid),
    Start(Uuid),
    Stop(Uuid),
    Destroy(Uuid),
    Execute(Uuid),
}
struct CancelFleet {
    store: FleetStore,
    who: Principal,
    run: Uuid,
}
/// Only the genuinely external native host is replaced. Fleet admission and
/// cancellation remain the real public store's decisions in PostgreSQL.
struct NativeHost {
    record: Mutex<Option<Machine>>,
    effects: Mutex<Vec<Effect>>,
    observe_error: bool,
    lose_create_reply: bool,
    cancel_on_create: Option<CancelFleet>,
}
impl NativeHost {
    fn new(record: Machine) -> Self {
        Self {
            record: Mutex::new(Some(record)),
            effects: Mutex::new(Vec::new()),
            observe_error: false,
            lose_create_reply: false,
            cancel_on_create: None,
        }
    }
    fn effects(&self) -> Vec<Effect> {
        self.effects.lock().unwrap().clone()
    }
}
#[async_trait::async_trait]
impl HeartboxHost for NativeHost {
    async fn create(&self, request: HeartboxCreate) -> Result<Machine> {
        self.effects
            .lock()
            .unwrap()
            .push(Effect::Create(request.id));
        let created = {
            let mut stored = self.record.lock().unwrap();
            let machine = stored.as_mut().expect("test host has one resource");
            machine.id = request.id;
            machine.name = Ownership {
                attempt: request.id,
                epoch: 1,
            }
            .name();
            machine.image = request.config.image;
            machine.vcpus = i32::from(request.config.vcpus);
            machine.mem_mib = request.config.mem_mib as i32;
            machine.disk_gib = request.config.disk_gib.map(|n| n as i32);
            machine.state = "stopped".into();
            machine.clone()
        };
        if let Some(cancel) = &self.cancel_on_create {
            cancel.store.cancel(&cancel.who, cancel.run).await?;
        }
        if self.lose_create_reply {
            return Err(Error::Host(
                "native create reply was lost after creation".into(),
            ));
        }
        Ok(created)
    }
    async fn observe(&self, _: Uuid, _: &str, id: Uuid) -> Result<Option<Machine>> {
        self.effects.lock().unwrap().push(Effect::Observe(id));
        if self.observe_error {
            return Err(Error::Host("native host inventory is unavailable".into()));
        }
        Ok(self.record.lock().unwrap().clone())
    }
    async fn start(&self, _: Uuid, _: &str, id: Uuid) -> Result<Machine> {
        self.effects.lock().unwrap().push(Effect::Start(id));
        let mut record = self.record.lock().unwrap();
        let machine = record.as_mut().expect("native create supplies a resource");
        machine.state = "running".into();
        Ok(machine.clone())
    }
    async fn stop(&self, _: Uuid, _: &str, id: Uuid) -> Result<Machine> {
        self.effects.lock().unwrap().push(Effect::Stop(id));
        let mut record = self.record.lock().unwrap();
        let machine = record.as_mut().expect("only an observed worker is stopped");
        machine.state = "stopped".into();
        Ok(machine.clone())
    }
    async fn destroy(&self, _: Uuid, _: &str, id: Uuid) -> Result<()> {
        self.effects.lock().unwrap().push(Effect::Destroy(id));
        *self.record.lock().unwrap() = None;
        Ok(())
    }
    async fn execute(
        &self,
        request: HeartboxExecution,
        _: &mut watch::Receiver<bool>,
    ) -> Result<Output> {
        self.effects
            .lock()
            .unwrap()
            .push(Effect::Execute(request.resource));
        Ok(Output::default())
    }
}

#[tokio::test]
async fn the_wrong_epoch_is_refused_before_the_native_host_receives_a_create() {
    let f = Fixture::new().await;
    let host = Arc::new(NativeHost::new(f.machine()));
    f.attach(host.clone());
    let owner = Ownership {
        epoch: f.attempt.epoch + 1,
        ..f.owner()
    };
    assert!(f.client.create(f.canonical, owner).await.is_err());
    assert!(
        host.effects().is_empty(),
        "a stale generation must not reach the host"
    );
    f.close().await;
}

#[tokio::test]
async fn another_canonical_machine_cannot_dispatch_this_attempts_worker() {
    let f = Fixture::new().await;
    let host = Arc::new(NativeHost::new(f.machine()));
    f.attach(host.clone());
    assert!(f.client.create(Uuid::new_v4(), f.owner()).await.is_err());
    assert!(
        host.effects().is_empty(),
        "the recorded canonical machine owns dispatch"
    );
    f.close().await;
}

#[tokio::test]
async fn another_resource_uuid_cannot_be_inspected_or_stopped_as_this_worker() {
    let f = Fixture::new().await;
    let host = Arc::new(NativeHost::new(f.machine()));
    f.attach(host.clone());
    let wrong = Uuid::new_v4().to_string();
    assert!(
        f.client
            .stop_owned(f.canonical, f.owner(), &wrong)
            .await
            .is_err()
    );
    assert!(
        host.effects().is_empty(),
        "wrong-resource cleanup must have no host effects"
    );
    f.close().await;
}

#[tokio::test]
async fn a_host_inventory_error_remains_an_error_instead_of_becoming_absence() {
    let f = Fixture::new().await;
    let host = Arc::new(NativeHost {
        observe_error: true,
        ..NativeHost::new(f.machine())
    });
    f.attach(host.clone());
    let observed = f.client.locate_creation(f.canonical, f.owner()).await;
    assert!(
        matches!(observed, Err(Error::Host(message)) if message.contains("inventory is unavailable"))
    );
    assert_eq!(host.effects(), vec![Effect::Observe(f.attempt.id)]);
    f.close().await;
}

async fn rejects_inventory_drift(change: impl FnOnce(&mut Machine)) {
    let f = Fixture::new().await;
    let mut machine = f.machine();
    change(&mut machine);
    let host = Arc::new(NativeHost::new(machine));
    f.attach(host.clone());
    assert!(
        matches!(
            f.client.locate_creation(f.canonical, f.owner()).await,
            Err(Error::Conflict(_))
        ),
        "unqualified native inventory must not become an execution resource"
    );
    assert_eq!(host.effects(), vec![Effect::Observe(f.attempt.id)]);
    f.close().await;
}

#[tokio::test]
async fn inventory_with_another_image_is_rejected() {
    rejects_inventory_drift(|machine| machine.image = "another-image".into()).await;
}
#[tokio::test]
async fn inventory_with_another_ownership_name_is_rejected() {
    rejects_inventory_drift(|machine| machine.name = "hb-another-attempt".into()).await;
}
#[tokio::test]
async fn inventory_with_another_machine_uuid_is_rejected() {
    rejects_inventory_drift(|machine| machine.id = Uuid::new_v4()).await;
}
#[tokio::test]
async fn inventory_with_another_cpu_limit_is_rejected() {
    rejects_inventory_drift(|machine| machine.vcpus += 1).await;
}
#[tokio::test]
async fn inventory_with_another_memory_limit_is_rejected() {
    rejects_inventory_drift(|machine| machine.mem_mib += 128).await;
}
#[tokio::test]
async fn inventory_with_another_disk_limit_is_rejected() {
    rejects_inventory_drift(|machine| machine.disk_gib = Some(9)).await;
}

#[tokio::test]
async fn an_unspecified_disk_limit_accepts_the_images_resolved_minimum_size() {
    let f = Fixture::new().await;
    let mut config = f.config.clone();
    config.disk_gib = None;
    let client = HeartboxClient::new(f.world.db.pool.clone(), config).unwrap();
    let mut machine = f.machine();
    machine.disk_gib = Some(8);
    let host = Arc::new(NativeHost::new(machine));
    let native: Arc<dyn HeartboxHost> = host.clone();
    client.attach(Arc::downgrade(&native)).unwrap();
    let observed = client
        .locate_creation(f.canonical, f.owner())
        .await
        .unwrap()
        .expect("the image may supply a minimum disk size when no explicit size is pinned");
    assert_eq!(observed.id, f.attempt.id.to_string());
    assert_eq!(host.effects(), vec![Effect::Observe(f.attempt.id)]);
    f.close().await;
}

#[tokio::test]
async fn a_lost_create_reply_is_not_replayed_and_the_exact_resource_remains_observable() {
    let f = Fixture::new().await;
    let host = Arc::new(NativeHost {
        lose_create_reply: true,
        ..NativeHost::new(f.machine())
    });
    f.attach(host.clone());
    assert!(matches!(
        f.client.create(f.canonical, f.owner()).await,
        Err(Error::Host(_))
    ));
    let observed = f
        .client
        .locate_creation(f.canonical, f.owner())
        .await
        .unwrap()
        .expect("the lost reply must not hide the already-created native worker");
    assert_eq!(observed.id, f.attempt.id.to_string());
    assert_eq!(observed.status, "stopped");
    assert_eq!(
        host.effects(),
        vec![Effect::Create(f.attempt.id), Effect::Observe(f.attempt.id)],
        "creation is sent once; recovery observes without another create or start"
    );
    f.close().await;
}

#[tokio::test]
async fn native_creation_refuses_to_run_without_a_composed_host() {
    let f = Fixture::new().await;
    assert!(f.client.qualify().await.is_err());
    assert!(matches!(
        f.client.create(f.canonical, f.owner()).await,
        Err(Error::Conflict(_))
    ));
    f.close().await;
}

#[tokio::test]
async fn cancellation_during_create_is_rechecked_before_any_start_effect() {
    let f = Fixture::new().await;
    let host = Arc::new(NativeHost {
        cancel_on_create: Some(CancelFleet {
            store: f.store.clone(),
            who: f.world.alice.clone(),
            run: f.run,
        }),
        ..NativeHost::new(f.machine())
    });
    f.attach(host.clone());
    assert!(matches!(
        f.client.create(f.canonical, f.owner()).await,
        Err(Error::Conflict(_))
    ));
    assert!(matches!(
        f.client
            .start_owned(f.canonical, f.owner(), &f.attempt.id.to_string())
            .await,
        Err(Error::Conflict(_))
    ));
    assert_eq!(
        host.effects(),
        vec![Effect::Create(f.attempt.id), Effect::Observe(f.attempt.id)],
        "the explicit start phase may inspect a cancelled fleet's stopped worker but cannot boot it"
    );
    f.close().await;
}

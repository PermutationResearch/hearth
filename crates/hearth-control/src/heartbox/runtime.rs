//! Owned asynchronous work behind the standalone HTTP, CLI and MCP front doors.

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::Duration;
use tokio::sync::watch;
use tokio::task::JoinHandle;
use uuid::Uuid;

use super::{
    Command, CommandKind, HeartboxStore, NewSession, OperationRequest, Session, Settings, scripts,
    types::{LifecycleState, SessionState},
};
use crate::fleet::heartbox::{HeartboxCreate, HeartboxExecution, HeartboxHost};
use crate::principal::Principal;
use crate::sshexec::Output;
use crate::{Error, Result};

struct Task {
    session: Uuid,
    cleanup: bool,
    cancel: watch::Sender<bool>,
    handle: JoinHandle<()>,
}

pub struct Heartboxes {
    pub store: HeartboxStore,
    pub settings: Settings,
    pub reviews: super::review_store::ReviewStore,
    pub publications: Arc<super::publisher::Publications>,
    host: OnceLock<Weak<dyn HeartboxHost>>,
    tasks: Mutex<HashMap<Uuid, Task>>,
    stopping: std::sync::atomic::AtomicBool,
}

impl Heartboxes {
    pub fn new(pool: deadpool_postgres::Pool, settings: Settings) -> Result<Self> {
        settings.validate()?;
        Ok(Self {
            store: HeartboxStore::new(pool.clone()),
            reviews: super::review_store::ReviewStore::new(pool.clone()),
            publications: Arc::new(super::publisher::Publications::new(
                pool,
                settings.projects.clone(),
            )),
            settings,
            host: OnceLock::new(),
            tasks: Mutex::new(HashMap::new()),
            stopping: std::sync::atomic::AtomicBool::new(false),
        })
    }

    pub fn attach(&self, host: Weak<dyn HeartboxHost>) -> Result<()> {
        self.host
            .set(host)
            .map_err(|_| Error::Conflict("standalone Heartbox host is already attached".into()))
    }

    fn host(&self) -> Result<Arc<dyn HeartboxHost>> {
        self.host
            .get()
            .and_then(Weak::upgrade)
            .ok_or_else(|| Error::Conflict("standalone Heartbox host is not composed".into()))
    }

    fn accepting(&self) -> Result<()> {
        if self.stopping.load(std::sync::atomic::Ordering::Acquire) {
            Err(Error::Conflict(
                "standalone Heartbox runtime is stopping".into(),
            ))
        } else {
            Ok(())
        }
    }

    pub async fn create(self: &Arc<Self>, who: &Principal, request: NewSession) -> Result<Session> {
        self.accepting()?;
        self.host()?;
        self.reap().await?;
        let (session, fresh) = self.store.reserve(who, &request, &self.settings).await?;
        if fresh || (session.state == SessionState::Creating && session.active_command.is_none()) {
            let initialize = OperationRequest {
                id: session.id,
                kind: CommandKind::Initialize,
                payload: json!({"seed_head":session.seed_head}),
                timeout_secs: self.settings.max_timeout_secs,
            };
            match self
                .store
                .admit(who, session.id, &initialize, &self.settings)
                .await
            {
                Ok((command, true)) => {
                    if let Err(error) = self.spawn_command(session.clone(), command.clone()) {
                        self.store
                            .finish(
                                session.id,
                                command.id,
                                session.epoch,
                                &Output::default(),
                                Some(&error.to_string()),
                            )
                            .await?;
                        return Err(error);
                    }
                }
                Ok(_) => {}
                Err(error) => {
                    self.store
                        .lifecycle(
                            session.id,
                            session.epoch,
                            LifecycleState::Uncertain,
                            Some(&error.to_string()),
                        )
                        .await?;
                    return Err(error);
                }
            }
        }
        self.store.get(who, session.id).await
    }

    pub async fn submit(
        self: &Arc<Self>,
        who: &Principal,
        id: Uuid,
        mut request: OperationRequest,
    ) -> Result<Command> {
        self.accepting()?;
        self.host()?;
        self.reap().await?;
        if request.kind == CommandKind::Initialize {
            return Err(Error::Invalid(
                "initialization is not an external command".into(),
            ));
        }
        let session = self.store.get(who, id).await?;
        if request.kind == CommandKind::Review {
            let paths: Vec<String> = serde_json::from_value(request.payload["paths"].clone())?;
            request.payload["paths"] = json!(super::review_types::normalize_paths(paths)?);
            request.payload["base"] = json!(session.seed_head);
        }
        // Validate before durable admission, so malformed argv/file requests do not consume work.
        let (argv, _) =
            scripts::arguments(request.kind.as_str(), &request.payload, &session.workdir())?;
        scripts::frame(&argv, &session.workdir())?;
        let (command, fresh) = self.store.admit(who, id, &request, &self.settings).await?;
        if fresh && let Err(error) = self.spawn_command(session.clone(), command.clone()) {
            self.store
                .finish(
                    session.id,
                    command.id,
                    session.epoch,
                    &Output::default(),
                    Some(&error.to_string()),
                )
                .await?;
            return Err(error);
        }
        Ok(command)
    }

    fn spawn_command(self: &Arc<Self>, session: Session, command: Command) -> Result<()> {
        let mut tasks = self.tasks.lock().expect("Heartbox task registry poisoned");
        self.accepting()?;
        let (cancel, mut receiver) = watch::channel(false);
        let service = self.clone();
        let operation = command.id;
        let session_id = session.id;
        let handle = tokio::spawn(async move {
            let result = service.run(&session, &command, &mut receiver).await;
            let (output, error) = match result {
                Ok(outcome) => outcome,
                Err(error) => (Output::default(), Some(error.to_string())),
            };
            if let Err(error) = service
                .store
                .finish(
                    session.id,
                    command.id,
                    session.epoch,
                    &output,
                    error.as_deref(),
                )
                .await
            {
                // The durable active record/deadline remains the recovery seam; never replay.
                eprintln!("heartbox command {operation} completion remains uncertain: {error}");
            }
        });
        tasks.insert(
            operation,
            Task {
                session: session_id,
                cleanup: false,
                cancel,
                handle,
            },
        );
        Ok(())
    }

    async fn run(
        &self,
        session: &Session,
        command: &Command,
        cancel: &mut watch::Receiver<bool>,
    ) -> Result<(Output, Option<String>)> {
        self.store
            .mark_running(session.id, command.id, session.epoch)
            .await?;
        self.check(session, command, cancel).await?;
        let host = self.host()?;
        let (argv, input, cwd) = if command.kind == CommandKind::Initialize {
            host.create(HeartboxCreate {
                id: session.id,
                user: session.owner_id,
                team: session.team.clone(),
                config: session.native(),
            })
            .await?;
            self.check(session, command, cancel).await?;
            host.start(session.owner_id, &session.team, session.id)
                .await?;
            self.check(session, command, cancel).await?;
            let observed = host
                .observe(session.owner_id, &session.team, session.id)
                .await?
                .ok_or_else(|| {
                    Error::Host("created Heartbox has no live resource observation".into())
                })?;
            if observed.state != "running" {
                return Err(Error::Host("Heartbox did not reach running state".into()));
            }
            let seed = self.store.seed_bundle(session.id).await?;
            let digest = format!("{:x}", Sha256::digest(&seed));
            (
                vec![
                    "python3".into(),
                    "-I".into(),
                    "-c".into(),
                    scripts::INITIALIZE.into(),
                    session.workdir(),
                    session.seed_head.clone(),
                    digest,
                ],
                seed,
                crate::people::home(&session.login),
            )
        } else {
            let (argv, input) =
                scripts::arguments(command.kind.as_str(), &command.payload, &session.workdir())?;
            (argv, input, session.workdir())
        };
        let request = HeartboxExecution {
            user: session.owner_id,
            team: session.team.clone(),
            resource: session.id,
            attempt: session.id,
            login: session.login.clone(),
            expected_uid: session.uid,
            workdir: cwd.clone(),
            argv: scripts::frame(&argv, &cwd)?,
            input,
            timeout: Duration::from_secs(u64::from(command.timeout_secs)),
        };
        let (signal, mut flag) = watch::channel(false);
        let execution = host.execute(request, &mut flag);
        tokio::pin!(execution);
        let output = {
            // Keep polling execution while authority checks await the database.
            // The native execution path performs its own admission queries; a
            // selected branch must not suspend it while waiting for their locks.
            let monitor = async {
                let mut tick = tokio::time::interval(Duration::from_millis(200));
                loop {
                    tokio::select! {
                        _ = cancel.changed() => return,
                        _ = tick.tick() => {
                            if self.check(session, command, cancel).await.is_err() {
                                return;
                            }
                        }
                    }
                }
            };
            tokio::pin!(monitor);
            tokio::select! {
                result = &mut execution => result?,
                _ = &mut monitor => {
                    let _ = signal.send(true);
                    let mut output = execution.await?;
                    output.cancelled = true;
                    output.status = None;
                    output
                }
            }
        };
        // Capture remains evidence if authority changes at completion.
        if self.check(session, command, cancel).await.is_err() {
            let mut interrupted = output;
            interrupted.cancelled = true;
            interrupted.status = None;
            return Ok((interrupted, None));
        }
        let error = self
            .validate_output(session, command, &output)
            .await
            .err()
            .map(|e| e.to_string());
        Ok((output, error))
    }

    async fn validate_output(
        &self,
        session: &Session,
        command: &Command,
        output: &Output,
    ) -> Result<()> {
        if command.kind == CommandKind::Initialize {
            checked(output, "workspace initialization")?;
            let initialized: Value = serde_json::from_slice(&output.stdout).map_err(|_| {
                Error::Host("Heartbox initialization returned invalid evidence".into())
            })?;
            if initialized["ready"] != true || initialized["seed_head"] != session.seed_head {
                return Err(Error::Host(
                    "Heartbox initialization seed does not match admission".into(),
                ));
            }
        }
        if command.kind == CommandKind::Review {
            checked(output, "selected review")?;
            let package = super::review_capture::from_capture(session, command, &output.stdout)?;
            self.reviews
                .persist(session.id, command.id, &package)
                .await?;
        }
        if command.kind == CommandKind::Collect {
            checked(output, "collection")?;
            let collected: Value = serde_json::from_slice(&output.stdout)
                .map_err(|_| Error::Host("Heartbox collection returned invalid evidence".into()))?;
            let bytes = STANDARD
                .decode(
                    collected["archive_base64"]
                        .as_str()
                        .ok_or_else(|| Error::Host("collection has no archive".into()))?,
                )
                .map_err(|_| Error::Host("invalid collection base64".into()))?;
            if bytes.len() > scripts::MAX_ARCHIVE_BYTES
                || collected["sha256"] != format!("{:x}", Sha256::digest(&bytes))
            {
                return Err(Error::Host(
                    "Heartbox collection digest/size mismatch".into(),
                ));
            }
            self.store
                .collect_artifact(
                    session.id,
                    command.id,
                    session.epoch,
                    &bytes,
                    collected["manifest"].clone(),
                )
                .await?;
        }
        Ok(())
    }

    async fn check(
        &self,
        session: &Session,
        command: &Command,
        cancel: &watch::Receiver<bool>,
    ) -> Result<()> {
        // A watch borrow must end before awaiting the database: send() takes
        // its write lock synchronously during cancellation and shutdown.
        let cancelled = { *cancel.borrow() || cancel.has_changed().is_err() };
        if cancelled || self.store.request_cancelled(session.id, command.id).await? {
            return Err(Error::Conflict(
                "Heartbox command cancelled; completion requires observed cleanup".into(),
            ));
        }
        self.store
            .require_current(session.id, session.epoch)
            .await
            .map(|_| ())
    }

    pub async fn cancel(&self, who: &Principal, id: Uuid, operation: Uuid) -> Result<Command> {
        let result = self.store.cancel(who, id, operation).await?;
        if let Some(task) = self
            .tasks
            .lock()
            .expect("Heartbox task registry poisoned")
            .get(&operation)
        {
            let _ = task.cancel.send(true);
        }
        Ok(result)
    }

    pub async fn destroy(
        self: &Arc<Self>,
        who: &Principal,
        id: Uuid,
        discard: bool,
    ) -> Result<Session> {
        self.accepting()?;
        self.host()?;
        self.reap().await?;
        let (session, _) = self.store.begin_destroy(who, id, discard).await?;
        if session.state == SessionState::Destroyed {
            return Ok(session);
        }
        {
            let mut tasks = self.tasks.lock().expect("Heartbox task registry poisoned");
            self.accepting()?;
            for task in tasks
                .values()
                .filter(|task| task.session == id && !task.cleanup)
            {
                let _ = task.cancel.send(true);
            }
            if !tasks
                .values()
                .any(|task| task.session == id && task.cleanup)
            {
                let service = self.clone();
                let operation = Uuid::new_v4();
                let (cancel, _receiver) = watch::channel(false);
                let handle = tokio::spawn(async move {
                    let epoch = session.epoch;
                    if let Err(error) = service.cleanup(session).await {
                        let _ = service
                            .store
                            .cleanup_error(id, epoch, &error.to_string())
                            .await;
                        eprintln!("Heartbox {id} cleanup remains pending: {error}");
                    }
                });
                tasks.insert(
                    operation,
                    Task {
                        session: id,
                        cleanup: true,
                        cancel,
                        handle,
                    },
                );
            }
        }
        self.store.get(who, id).await
    }

    async fn cleanup(&self, session: Session) -> Result<()> {
        // Join local transport tasks before whole-machine stop. A crashed remote
        // instance's active record must first reach its explicit uncertain deadline.
        let handles = {
            let mut tasks = self.tasks.lock().expect("Heartbox task registry poisoned");
            let ids = tasks
                .iter()
                .filter_map(|(id, t)| (t.session == session.id && !t.cleanup).then_some(*id))
                .collect::<Vec<_>>();
            ids.into_iter()
                .filter_map(|id| tasks.remove(&id))
                .map(|task| task.handle)
                .collect::<Vec<_>>()
        };
        let mut join_error = None;
        for handle in handles {
            if let Err(error) = handle.await {
                join_error
                    .get_or_insert_with(|| Error::Internal(format!("Heartbox task join: {error}")));
            }
        }
        if let Some(error) = join_error {
            return Err(error);
        }
        let deadline = tokio::time::Instant::now()
            + Duration::from_secs(u64::from(self.settings.max_timeout_secs) + 40);
        loop {
            self.store.expire_active(session.id).await?;
            let current = self
                .store
                .session_binding(session.id)
                .await?
                .ok_or_else(|| Error::NotFound("Heartbox cleanup identity disappeared".into()))?;
            if current.active_command.is_none() {
                break;
            }
            if tokio::time::Instant::now() >= deadline {
                return Err(Error::Conflict(
                    "Heartbox active work has not joined; diagnostic resource retained".into(),
                ));
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        let host = self.host()?;
        if let Some(resource) = host
            .observe(session.owner_id, &session.team, session.id)
            .await?
        {
            if resource.state != "stopped" {
                host.stop(session.owner_id, &session.team, session.id)
                    .await?;
            }
            if let Some(stopped) = host
                .observe(session.owner_id, &session.team, session.id)
                .await?
                && stopped.state != "stopped"
            {
                return Err(Error::Host(
                    "Heartbox stop lacks a live stopped observation".into(),
                ));
            }
            host.destroy(session.owner_id, &session.team, session.id)
                .await?;
        }
        if host
            .observe(session.owner_id, &session.team, session.id)
            .await?
            .is_some()
        {
            return Err(Error::Host(
                "Heartbox exact resource remains after deletion".into(),
            ));
        }
        self.store.end_destroy(session.id, session.epoch).await?;
        Ok(())
    }

    async fn reap(&self) -> Result<()> {
        let handles = {
            let mut tasks = self.tasks.lock().expect("Heartbox task registry poisoned");
            let ids = tasks
                .iter()
                .filter_map(|(id, t)| t.handle.is_finished().then_some(*id))
                .collect::<Vec<_>>();
            ids.into_iter()
                .filter_map(|id| tasks.remove(&id))
                .map(|task| task.handle)
                .collect::<Vec<_>>()
        };
        let mut join_error = None;
        for handle in handles {
            if let Err(error) = handle.await {
                join_error
                    .get_or_insert_with(|| Error::Internal(format!("Heartbox task join: {error}")));
            }
        }
        if let Some(error) = join_error {
            return Err(error);
        }
        Ok(())
    }

    /// Cancel and join runtime-owned tasks before the application releases authority.
    pub fn request_stop(&self) {
        self.publications.request_stop();
        self.stopping
            .store(true, std::sync::atomic::Ordering::Release);
        for task in self
            .tasks
            .lock()
            .expect("Heartbox task registry poisoned")
            .values()
        {
            let _ = task.cancel.send(true);
        }
    }

    /// Await all work previously admitted by this runtime.
    pub async fn shutdown(&self) -> Result<()> {
        self.request_stop();
        let mut join_error = None;
        loop {
            let tasks = {
                let mut tasks = self.tasks.lock().expect("Heartbox task registry poisoned");
                for task in tasks.values() {
                    let _ = task.cancel.send(true);
                }
                tasks.drain().map(|(_, t)| t.handle).collect::<Vec<_>>()
            };
            if tasks.is_empty() {
                break;
            }
            for task in tasks {
                if let Err(error) = task.await {
                    join_error.get_or_insert_with(|| {
                        Error::Internal(format!("Heartbox shutdown join: {error}"))
                    });
                }
            }
        }
        if let Err(error) = self.publications.shutdown().await {
            join_error.get_or_insert(error);
        }
        match join_error {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }
}

fn checked(output: &Output, phase: &str) -> Result<()> {
    if output.status != Some(0) || output.completion_uncertain() || output.dropped != 0 {
        return Err(Error::Host(format!(
            "Heartbox {phase} lacks complete successful evidence (exit {:?}, timeout {}, cancelled {}, dropped {})",
            output.status, output.timed_out, output.cancelled, output.dropped
        )));
    }
    Ok(())
}

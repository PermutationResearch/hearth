//! Runtime-owned selected import, verified reversal and observation-only recovery.
use super::publication_io::{self, PublicationExecution, PublicationHost};
use super::publication_store::PublicationStore;
use super::publication_types::{Project, Publication};
use super::review_store::ReviewStore;
use crate::fleet::integration::{
    ArtifactReceipt, CommandResult, IntegrationExecutor, IntegrationTarget, Integrator, Proposal,
    PublicationOutcome, PublicationState, VerificationOutcome,
};
use crate::principal::Principal;
use crate::{Error, Result};
use serde::Deserialize;
use serde_json::json;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::Duration;
use tokio::sync::watch;
use tokio::task::JoinHandle;
use uuid::Uuid;

struct Task {
    session: Uuid,
    cancel: watch::Sender<bool>,
    handle: JoinHandle<()>,
}
pub struct Publications {
    pub store: PublicationStore,
    pub reviews: ReviewStore,
    projects: Vec<Project>,
    host: OnceLock<Weak<dyn PublicationHost>>,
    tasks: Mutex<HashMap<Uuid, Task>>,
    stopping: AtomicBool,
}
impl Publications {
    pub fn new(pool: deadpool_postgres::Pool, projects: Vec<Project>) -> Self {
        Self {
            store: PublicationStore::new(pool.clone()),
            reviews: ReviewStore::new(pool),
            projects,
            host: OnceLock::new(),
            tasks: Mutex::new(HashMap::new()),
            stopping: AtomicBool::new(false),
        }
    }
    pub fn attach(&self, host: Weak<dyn PublicationHost>) -> Result<()> {
        self.host
            .set(host)
            .map_err(|_| Error::Conflict("canonical publication host already attached".into()))
    }
    fn host(&self) -> Result<Arc<dyn PublicationHost>> {
        self.host
            .get()
            .and_then(Weak::upgrade)
            .ok_or_else(|| Error::Conflict("canonical publication host is not composed".into()))
    }
    fn accepting(&self) -> Result<()> {
        if self.stopping.load(Ordering::Acquire) {
            Err(Error::Conflict(
                "Heartbox publication runtime is stopping".into(),
            ))
        } else {
            Ok(())
        }
    }
    async fn project(
        &self,
        who: &Principal,
        session: Uuid,
        id: Uuid,
        name: &str,
    ) -> Result<Project> {
        if let Some(project) = self.projects.iter().find(|p| p.name == name) {
            return Ok(project.clone());
        }
        match self.store.get(who, session, id).await {
            Ok(p) if p.project.name == name => Ok(p.project),
            Ok(_) => Err(Error::Conflict(
                "publication ID names another project".into(),
            )),
            Err(Error::NotFound(_)) => Err(Error::Invalid(
                "no configured Heartbox publication project with that name".into(),
            )),
            Err(error) => Err(error),
        }
    }
    /// Publish a review into a project. A person's decision: a CLI token, which an agent
    /// on the person's computer can hold, is refused and pointed at the review page,
    /// and the caller names the manifest hash it showed, which must be the review's
    /// (docs/decisions/decisions-need-a-browser.md).
    pub async fn import(
        self: &Arc<Self>,
        who: &Principal,
        session: Uuid,
        review: Uuid,
        id: Uuid,
        project: &str,
        shown_manifest_sha256: &str,
    ) -> Result<Publication> {
        if who.is_token() {
            return Err(Error::BrowserRequired(format!(
                "Importing a Heartbox review needs a browser: a CLI token cannot do this. \
                 Approve it on its review page in the console: /heartboxes/{session}/reviews/{review}"
            )));
        }
        // The lookup checks the person may see this Heartbox before anything else is said.
        let manifest = self.store.review_manifest(who, session, review).await?;
        if shown_manifest_sha256.is_empty() {
            return Err(Error::Invalid(
                "an import names the manifest hash of the review it was shown (manifest_sha256)"
                    .into(),
            ));
        }
        if manifest != shown_manifest_sha256 {
            return Err(Error::Conflict(format!(
                "this review's manifest hash is {manifest}, not the {shown_manifest_sha256} \
                 you were shown; reload the review before importing it"
            )));
        }
        self.accepting()?;
        self.host()?;
        self.reap().await?;
        let project = self.project(who, session, id, project).await?;
        let (p, fresh) = self
            .store
            .admit_import(who, session, review, id, &project, 7200)
            .await?;
        if fresh {
            self.dispatch(p, false).await?;
        }
        self.store.get(who, session, id).await
    }
    pub async fn undo(
        self: &Arc<Self>,
        who: &Principal,
        session: Uuid,
        original: Uuid,
        id: Uuid,
    ) -> Result<Publication> {
        self.accepting()?;
        self.host()?;
        self.reap().await?;
        let original_record = self.store.get(who, session, original).await?;
        let project = self
            .project(who, session, id, &original_record.project.name)
            .await?;
        let (p, fresh) = self
            .store
            .admit_undo(who, session, original, id, &project, 7200)
            .await?;
        if fresh {
            self.dispatch(p, false).await?;
        }
        self.store.get(who, session, id).await
    }
    async fn dispatch(self: &Arc<Self>, p: Publication, observe: bool) -> Result<()> {
        let session = p.session_id;
        let id = p.id;
        if let Err(error) = self.spawn(p, observe) {
            if observe {
                self.store
                    .finish_observation(session, id, "uncertain", Some(&error.to_string()), None)
                    .await?;
            } else {
                self.store
                    .finish(session, id, "uncertain", Some(&error.to_string()), None)
                    .await?;
            }
            return Err(error);
        }
        Ok(())
    }
    fn spawn(self: &Arc<Self>, p: Publication, observe: bool) -> Result<()> {
        let mut tasks = self
            .tasks
            .lock()
            .expect("publication task registry poisoned");
        self.accepting()?;
        if tasks.contains_key(&p.id) {
            return Err(Error::Conflict(
                "publication execution is still owned".into(),
            ));
        }
        let (cancel, flag) = watch::channel(false);
        let runtime = self.clone();
        let id = p.id;
        let session = p.session_id;
        let handle = tokio::spawn(async move {
            let result = if observe {
                runtime.observe(p.clone(), flag).await
            } else {
                runtime.drive(p.clone(), flag).await
            };
            if let Err(error) = result {
                let recorded = if observe {
                    runtime
                        .store
                        .finish_observation(
                            session,
                            id,
                            "uncertain",
                            Some(&error.to_string()),
                            None,
                        )
                        .await
                } else {
                    runtime
                        .store
                        .finish(session, id, "uncertain", Some(&error.to_string()), None)
                        .await
                };
                if let Err(record_error) = recorded {
                    eprintln!(
                        "Heartbox publication {id} outcome remains uncertain: {error}; persistence: {record_error}"
                    );
                }
            }
        });
        tasks.insert(
            id,
            Task {
                session,
                cancel,
                handle,
            },
        );
        Ok(())
    }
    async fn drive(
        self: &Arc<Self>,
        queued: Publication,
        cancel: watch::Receiver<bool>,
    ) -> Result<()> {
        let p = match self.store.claim(queued.session_id, queued.id).await {
            Ok(record) => record,
            Err(error @ Error::Denied(_)) => {
                self.store
                    .finish(
                        queued.session_id,
                        queued.id,
                        "cancelled",
                        Some(&error.to_string()),
                        None,
                    )
                    .await?;
                return Ok(());
            }
            Err(error) => return Err(error),
        };
        let executor = Canonical {
            runtime: self.clone(),
            publication: p.clone(),
            cancel,
            observing: false,
        };
        let integrator = integrator(executor.clone(), &p)?;
        let preparing = self.prepare(&p, &executor, &integrator).await;
        let candidate = match preparing {
            Ok(candidate) => candidate,
            Err(
                error @ (Error::Conflict(_)
                | Error::Invalid(_)
                | Error::Denied(_)
                | Error::NotFound(_)),
            ) => {
                self.store
                    .finish(
                        p.session_id,
                        p.id,
                        "conflict",
                        Some(&error.to_string()),
                        None,
                    )
                    .await?;
                return Ok(());
            }
            Err(error) => return Err(error),
        };
        // No publish call has started at this point. A joined verification
        // refusal (for example checks changing candidate source) releases the
        // target; transport loss still retains uncertain ownership.
        let verification = match integrator
            .verify_outcome(candidate, &p.project.verification)
            .await
        {
            Ok(outcome) => outcome,
            Err(
                error @ (Error::Conflict(_)
                | Error::Invalid(_)
                | Error::Denied(_)
                | Error::NotFound(_)),
            ) => {
                self.store
                    .finish(
                        p.session_id,
                        p.id,
                        "conflict",
                        Some(&error.to_string()),
                        None,
                    )
                    .await?;
                return Ok(());
            }
            Err(error) => return Err(error),
        };
        let verified = match verification {
            VerificationOutcome::Verified(verified) => verified,
            VerificationOutcome::Rejected(rejected) => {
                self.store
                    .finish(
                        p.session_id,
                        p.id,
                        "rejected",
                        Some("configured verification failed; canonical target was not published"),
                        Some(serde_json::to_value(rejected)?),
                    )
                    .await?;
                return Ok(());
            }
        };
        let evidence = json!({"status":0,"candidate":verified.candidate(),
            "verification_sha256":verified.verification_sha256(),"log_sha256":verified.log_sha256(),
            "log_path":verified.log_path(),"intent_path":verified.candidate().intent_path()});
        self.store
            .record_verified(p.session_id, p.id, evidence)
            .await?;
        // A lost publish response is ambiguous even if earlier preparation was clean.
        // Only a later independently owned observation may resolve this intent.
        match integrator.publish_outcome(&verified, p.epoch).await? {
            PublicationOutcome::Published(_) => {}
            PublicationOutcome::Refused { exit_code } => {
                let why = format!(
                    "canonical publication precondition refused (exit {exit_code}); target was not changed by this publication"
                );
                self.store
                    .finish(p.session_id, p.id, "conflict", Some(&why), None)
                    .await?;
                return Ok(());
            }
        }
        let result = integrator.reconcile(verified.candidate()).await?;
        if matches!(
            result.state,
            PublicationState::Published | PublicationState::AlreadyPublished
        ) {
            self.store
                .finish(
                    p.session_id,
                    p.id,
                    "published",
                    None,
                    Some(serde_json::to_value(result)?),
                )
                .await?;
        } else {
            self.store
                .finish(
                    p.session_id,
                    p.id,
                    "uncertain",
                    Some("publication send and independent target observation disagree"),
                    None,
                )
                .await?;
        }
        Ok(())
    }
    async fn prepare(
        &self,
        p: &Publication,
        executor: &Canonical,
        integrator: &Integrator<Canonical>,
    ) -> Result<crate::fleet::integration::Candidate> {
        let who = owner(p);
        let (input, reverse, paths, expected) = if let Some(review) = p.review_id {
            let package = self.reviews.package(&who, p.session_id, review).await?;
            let paths = package
                .files
                .iter()
                .filter(|f| f.changed())
                .map(|f| f.path.clone())
                .collect::<Vec<_>>();
            let expected = Some((
                package.base.clone(),
                package.head.clone(),
                super::review_types::sha256(&package.bundle()?),
            ));
            (package.canonical_bytes()?, false, paths, expected)
        } else {
            let original = p
                .reverse_of
                .ok_or_else(|| Error::Conflict("publication has no selected source".into()))?;
            let record = self.store.get(&who, p.session_id, original).await?;
            if record.state != "published" {
                return Err(Error::Conflict("undo source is not published".into()));
            }
            let proof = record
                .evidence
                .as_ref()
                .ok_or_else(|| Error::Conflict("undo has no retained verification proof".into()))?;
            let paths: Vec<String> =
                serde_json::from_value(proof["candidate"]["proposal"]["allowed_paths"].clone())?;
            let input = serde_json::to_vec(
                &json!({"reverse_of":original,"commit":proof["candidate"]["commit"],"parent":proof["candidate"]["parent"]}),
            )?;
            (input, true, paths, None)
        };
        let result = executor
            .execute_input(
                &publication_io::staging_script(p, reverse),
                input,
                Duration::from_secs(120),
            )
            .await?;
        if result.status != Some(0) {
            return Err(Error::Conflict(
                "selected proposal staging refused; inspect retained operation evidence".into(),
            ));
        }
        let staged: Staged = serde_json::from_slice(&result.stdout)
            .map_err(|_| Error::Host("proposal staging returned invalid evidence".into()))?;
        if !super::review_types::oid(&staged.base)
            || !super::review_types::oid(&staged.head)
            || staged.bytes == 0
            || staged.bytes > super::review_types::MAX_PACKAGE_BYTES
        {
            return Err(Error::Host(
                "proposal staging identity or size mismatch".into(),
            ));
        }
        if let Some((base, head, digest)) = expected
            && (staged.base != base || staged.head != head || staged.sha256 != digest)
        {
            return Err(Error::Host(
                "staged proposal differs from immutable selected review".into(),
            ));
        }
        let proposal = Proposal {
            task: None,
            attempt: p.id,
            epoch: p.epoch,
            base: staged.base,
            head: staged.head,
            allowed_paths: paths,
        };
        let receipt = integrator
            .receive_bundle(&proposal, &publication_io::incoming_path(p), &staged.sha256)
            .await?;
        self.store
            .record_receipt(p.session_id, p.id, &receipt)
            .await?;
        integrator.prepare(&proposal, &receipt, p.epoch).await
    }
    pub async fn cancel(&self, who: &Principal, session: Uuid, id: Uuid) -> Result<Publication> {
        let record = self.store.cancel(who, session, id).await?;
        if let Some(task) = self
            .tasks
            .lock()
            .expect("publication task registry poisoned")
            .get(&id)
        {
            let _ = task.cancel.send(true);
        }
        Ok(record)
    }
    pub async fn reconcile(
        self: &Arc<Self>,
        who: &Principal,
        session: Uuid,
        id: Uuid,
    ) -> Result<Publication> {
        self.accepting()?;
        self.host()?;
        self.reap().await?;
        self.store.get(who, session, id).await?;
        {
            let tasks = self
                .tasks
                .lock()
                .expect("publication task registry poisoned");
            if let Some(task) = tasks.get(&id) {
                if task.session != session {
                    return Err(Error::Denied(
                        "publication execution belongs to another session".into(),
                    ));
                }
                let _ = task.cancel.send(true);
                return Err(Error::Conflict(
                    "original execution is still joining; inspect status before observation".into(),
                ));
            }
        }
        let (p, fresh) = self.store.begin_reconcile(who, session, id).await?;
        if fresh {
            self.dispatch(p, true).await?;
        }
        self.store.get(who, session, id).await
    }
    async fn observe(
        self: &Arc<Self>,
        p: Publication,
        cancel: watch::Receiver<bool>,
    ) -> Result<()> {
        let receipt: ArtifactReceipt =
            serde_json::from_value(p.artifact_receipt.clone().ok_or_else(|| {
                Error::Conflict("no durable artifact proof; operator inspection required".into())
            })?)?;
        let evidence = p.evidence.as_ref().ok_or_else(|| {
            Error::Conflict("no verified publication proof; operator inspection required".into())
        })?;
        let proposal: Proposal = serde_json::from_value(evidence["candidate"]["proposal"].clone())?;
        let executor = Canonical {
            runtime: self.clone(),
            publication: p.clone(),
            cancel,
            observing: true,
        };
        let integration = integrator(executor, &p)?;
        let result = integration
            .observe_recorded(&proposal, &receipt, evidence)
            .await?;
        let state = match result.state {
            PublicationState::Published | PublicationState::AlreadyPublished => "published",
            PublicationState::NotPublished => "not_published",
            PublicationState::TargetMoved => "uncertain",
        };
        if state == "uncertain" {
            let why = format!(
                "canonical target moved to {}; retained evidence requires inspection",
                result.observed_target
            );
            self.store
                .finish_observation(p.session_id, p.id, state, Some(&why), None)
                .await?;
        } else {
            self.store
                .finish_observation(
                    p.session_id,
                    p.id,
                    state,
                    None,
                    Some(serde_json::to_value(result)?),
                )
                .await?;
        }
        Ok(())
    }
    async fn reap(&self) -> Result<()> {
        let handles = {
            let mut tasks = self
                .tasks
                .lock()
                .expect("publication task registry poisoned");
            let ids = tasks
                .iter()
                .filter_map(|(id, t)| t.handle.is_finished().then_some(*id))
                .collect::<Vec<_>>();
            ids.into_iter()
                .filter_map(|id| tasks.remove(&id))
                .map(|t| t.handle)
                .collect::<Vec<_>>()
        };
        join(handles).await
    }
    pub fn request_stop(&self) {
        self.stopping.store(true, Ordering::Release);
        for task in self
            .tasks
            .lock()
            .expect("publication task registry poisoned")
            .values()
        {
            let _ = task.cancel.send(true);
        }
    }
    pub async fn shutdown(&self) -> Result<()> {
        self.request_stop();
        let handles = {
            self.tasks
                .lock()
                .expect("publication task registry poisoned")
                .drain()
                .map(|(_, t)| t.handle)
                .collect::<Vec<_>>()
        };
        join(handles).await
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Staged {
    base: String,
    head: String,
    sha256: String,
    bytes: usize,
}
#[derive(Clone)]
struct Canonical {
    runtime: Arc<Publications>,
    publication: Publication,
    cancel: watch::Receiver<bool>,
    observing: bool,
}
impl Canonical {
    async fn check(&self) -> Result<()> {
        let cancelled = { *self.cancel.borrow() || self.cancel.has_changed().is_err() };
        if cancelled {
            return Err(Error::Conflict("publication cancelled".into()));
        }
        let current = self
            .runtime
            .store
            .require_current(self.publication.session_id, self.publication.id)
            .await?;
        let matches_phase = if self.observing {
            current.state == "reconciling"
        } else {
            matches!(current.state.as_str(), "preparing" | "verified")
        };
        if !matches_phase {
            return Err(Error::Conflict(
                "publication execution phase was superseded".into(),
            ));
        }
        Ok(())
    }
    async fn execute_input(
        &self,
        script: &str,
        input: Vec<u8>,
        timeout: Duration,
    ) -> Result<CommandResult> {
        self.check().await?;
        let p = &self.publication;
        let request = PublicationExecution {
            user: p.owner_id,
            team: p.team.clone(),
            machine: p.project.machine,
            operation: p.id,
            login: p.login.clone(),
            expected_uid: p.uid,
            repository: p.project.repository.clone(),
            script: script.into(),
            input,
            timeout,
        };
        let host = self.runtime.host()?;
        let (signal, mut flag) = watch::channel(false);
        let execution = host.execute(request, &mut flag);
        tokio::pin!(execution);
        let output = {
            let monitor = async {
                let mut tick = tokio::time::interval(Duration::from_millis(200));
                loop {
                    tick.tick().await;
                    if self.check().await.is_err() {
                        return;
                    }
                }
            };
            tokio::pin!(monitor);
            tokio::select! {
                result=&mut execution=>result?,
                _=&mut monitor=>{let _=signal.send(true);let _joined=execution.await?;
                    return Err(Error::Host("publication cancelled or authority lost; joined transport, inspect retained evidence".into()));}
            }
        };
        self.check().await?;
        if output.completion_uncertain() || output.dropped != 0 {
            return Err(Error::Host(
                "canonical execution completion or capture is uncertain".into(),
            ));
        }
        Ok(CommandResult {
            status: output.status,
            stdout: output.stdout,
            stderr: output.stderr,
        })
    }
}
#[async_trait::async_trait]
impl IntegrationExecutor for Canonical {
    async fn execute(&self, script: &str, timeout: Duration) -> Result<CommandResult> {
        self.execute_input(script, Vec::new(), timeout).await
    }
}
fn integrator(executor: Canonical, p: &Publication) -> Result<Integrator<Canonical>> {
    Integrator::new(
        executor,
        IntegrationTarget {
            repository: p.project.repository.clone(),
            target_ref: p.project.target_ref.clone(),
            artifact_root: p.project.artifact_root.clone(),
            author_name: p.login.clone(),
            author_email: format!("{}@hearth.invalid", p.login),
        },
    )
}
fn owner(p: &Publication) -> Principal {
    Principal::User {
        id: p.owner_id,
        instance_admin: false,
        via: crate::principal::Via::Internal,
    }
}
async fn join(handles: Vec<JoinHandle<()>>) -> Result<()> {
    let mut error = None;
    for handle in handles {
        if let Err(e) = handle.await {
            error.get_or_insert_with(|| Error::Internal(format!("publication task join: {e}")));
        }
    }
    error.map_or(Ok(()), Err)
}

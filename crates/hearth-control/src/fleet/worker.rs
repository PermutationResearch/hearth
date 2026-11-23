//! Production attempt pipeline. Infrastructure and worker exits are evidence;
//! PostgreSQL admission and independently observed Git publication own success.
use super::heartbox::Ownership;
use super::integration::{
    CommandResult, IntegrationExecutor, IntegrationTarget, Integrator, Proposal, PublicationState,
    Verification, VerificationOutcome,
};
use super::runtime::{FleetProject, FleetRuntime};
use super::store::{Attempt, FleetStore, validate_hash};
use super::transport::HeartboxCommand;
use crate::db::GenericClient;
use crate::sshexec::{SshTarget, quote};
use crate::threads::{HomeIntegrationExecutor, Threads};
use crate::tools::MachineCommand;
use crate::{Error, Result};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::watch;
use tokio::time::Instant;
use uuid::Uuid;
#[path = "worker_scripts.rs"]
mod scripts;
/// The size `private_bundle` accepts when the bundle is received.
const BRANCH_BUNDLE_BYTES: u64 = 67_108_864;

/// A branch written to a bundle by [`export_branch_script`].
pub struct ExportedBranch {
    pub head: String,
    pub bundle_sha256: String,
}

/// A fixed script that writes the committed work of the worktree at `workdir` to
/// `stage/branch.bundle`, without using the repository's config or hooks.
pub fn export_branch_script(
    workdir: &str,
    branch: &str,
    base: &str,
    stage: &str,
) -> Result<String> {
    if !branch.starts_with("hearth/agent-") || branch.contains(['\n', '\r', '\0']) {
        return Err(Error::Invalid(format!(
            "{branch} is not a subagent's branch"
        )));
    }
    Ok(format!(
        "{}\nWD={}\nREF={}\nBASE={}\nDIR={}\nLIMIT={BRANCH_BUNDLE_BYTES}\n{}\n{}",
        scripts::ENV,
        quote(workdir),
        quote(&format!("refs/heads/{branch}")),
        quote(base),
        quote(stage),
        scripts::VIEW,
        scripts::EXPORT_BRANCH,
    ))
}

/// What [`export_branch_script`] reported, with its refusals in a person's words.
pub fn parse_exported_branch(
    result: &super::integration::CommandResult,
    branch: &str,
) -> Result<ExportedBranch> {
    match result.status {
        Some(0) => {}
        Some(24) => return Err(Error::Conflict(format!("its worktree is not on {branch}"))),
        Some(25) => {
            return Err(Error::Conflict(format!(
                "{branch} has uncommitted changes; commit them or discard them first"
            )));
        }
        Some(26) => return Err(Error::Conflict(format!("{branch} has no commits to land"))),
        Some(27) => {
            return Err(Error::Conflict(format!(
                "{branch} no longer starts from where it was made"
            )));
        }
        Some(28) => return Err(Error::Conflict(format!("{branch} is too large to land"))),
        status => {
            return Err(Error::Host(format!(
                "could not export {branch} (status {status:?})"
            )));
        }
    }
    let text = String::from_utf8_lossy(&result.stdout);
    let mut fields = text.split_whitespace();
    match (fields.next(), fields.next(), fields.next()) {
        (Some(head), Some(sha), None) => Ok(ExportedBranch {
            head: head.to_owned(),
            bundle_sha256: sha.to_owned(),
        }),
        _ => Err(Error::Host("invalid branch export evidence".into())),
    }
}

/// Configuration-free Git environment shared by standalone artifact inspection.
pub(crate) fn workspace_environment() -> &'static str {
    scripts::ENV
}
/// A private Git metadata view never executes repository configuration programs.
pub(crate) fn workspace_view() -> &'static str {
    scripts::VIEW
}

/// Transfer uses 1 MiB chunks, below canonical SSH's 4 MiB output bound.
pub const MAX_BUNDLE_BYTES: usize = 64 * 1024 * 1024;
const CHUNK: usize = 1024 * 1024;
#[derive(Clone, Debug)]
pub struct WorkerWorkspace {
    workdir: String,
    base: String,
    seed: String,
    key: String,
    author_name: String,
    author_email: String,
}
#[derive(Debug)]
pub struct CollectedProposal {
    pub head: String,
    pub bundle: Vec<u8>,
    pub sha256: String,
}
impl WorkerWorkspace {
    pub fn new(
        attempt: &Attempt,
        workdir: &str,
        base: &str,
        seed: &str,
        name: &str,
        email: &str,
    ) -> Result<Self> {
        Ownership {
            attempt: attempt.id,
            epoch: attempt.epoch,
        }
        .validate()?;
        validate_hash(base)?;
        validate_hash(seed)?;
        path(workdir)?;
        if name.is_empty()
            || name.len() > 100
            || !name
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"_-. ".contains(&c))
            || email.is_empty()
            || email.len() > 200
            || !email
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"_-+.@".contains(&c))
        {
            return Err(Error::Invalid(
                "worker requires a bounded explicit Git identity".into(),
            ));
        }
        Ok(Self {
            workdir: workdir.into(),
            base: base.into(),
            seed: seed.into(),
            key: format!("{}-e{}", attempt.id.simple(), attempt.epoch),
            author_name: name.into(),
            author_email: email.into(),
        })
    }
    fn variables(&self) -> String {
        format!(
            "{}\nWD={}\nBASE={}\nSEED={}\nKEY={}\nLIMIT={}",
            scripts::ENV,
            quote(&self.workdir),
            quote(&self.base),
            quote(&self.seed),
            quote(&self.key),
            MAX_BUNDLE_BYTES,
        )
    }
    fn context(&self) -> String {
        format!("{}\n{}", self.variables(), scripts::VIEW)
    }
    fn grouped(script: &str) -> String {
        let command = format!("exec bash --noprofile --norc -c {}", quote(script));
        crate::sshexec::group_script(".", &command)
    }
    pub async fn initialize(
        &self,
        command: &dyn MachineCommand,
        target: &SshTarget,
        seed_bundle: Vec<u8>,
        cancel: &mut watch::Receiver<bool>,
        timeout: Duration,
    ) -> Result<()> {
        if seed_bundle.is_empty() || seed_bundle.len() > MAX_BUNDLE_BYTES {
            return Err(Error::Invalid(
                "worker seed bundle does not match its requested base".into(),
            ));
        }
        let script = format!(
            "{}\nAUTHOR_NAME={}\nAUTHOR_EMAIL={}\nSEED_SHA={}\n{}\n{}\n{}",
            self.variables(),
            quote(&self.author_name),
            quote(&self.author_email),
            quote(&sha(&seed_bundle)),
            scripts::PREPARE_WORKSPACE,
            scripts::VIEW,
            scripts::INITIALIZE
        );
        let script = Self::grouped(&script);
        let out = command
            .run(target, &script, Some(seed_bundle), timeout, cancel)
            .await?;
        checked_worker(&out, "worker initialization")?;
        if out.stdout != b"ready\n" {
            return Err(Error::Host(
                "worker initialization returned incomplete evidence".into(),
            ));
        }
        Ok(())
    }
    pub async fn collect(
        &self,
        command: &dyn MachineCommand,
        target: &SshTarget,
        cancel: &mut watch::Receiver<bool>,
        timeout: Duration,
    ) -> Result<CollectedProposal> {
        let deadline = Instant::now() + timeout;
        let script = Self::grouped(&format!("{}\n{}", self.context(), scripts::CAPTURE));
        let out = command
            .run(target, &script, None, remaining(deadline, 120)?, cancel)
            .await?;
        checked_worker(&out, "worker proposal capture")?;
        let text = std::str::from_utf8(&out.stdout)
            .map_err(|_| Error::Host("invalid worker proposal evidence".into()))?;
        let fields: Vec<_> = text.lines().collect();
        if fields.len() != 3 {
            return Err(Error::Host("incomplete worker proposal evidence".into()));
        }
        validate_hash(fields[0])?;
        let (bytes, digest) = size_digest(fields[1], fields[2])?;
        let mut bundle = Vec::with_capacity(bytes);
        for part in 0..bytes.div_ceil(CHUNK) {
            check_cancel(cancel)?;
            let script = format!(
                "{}\nKEY={}\nBYTES={}\nSHA={}\nCHUNK={}\n{}",
                scripts::ENV,
                quote(&self.key),
                bytes,
                quote(digest),
                part,
                scripts::READ_BUNDLE
            );
            let script = Self::grouped(&script);
            let out = command
                .run(target, &script, None, remaining(deadline, 120)?, cancel)
                .await?;
            checked_worker(&out, "worker bundle read")?;
            append_chunk(&mut bundle, out.stdout, bytes, part)?;
        }
        if sha(&bundle) != digest {
            return Err(Error::Conflict(
                "worker bundle integrity changed during collection".into(),
            ));
        }
        Ok(CollectedProposal {
            head: fields[0].into(),
            bundle,
            sha256: digest.into(),
        })
    }
}
#[derive(Clone)]
struct FencedHome {
    home: Arc<HomeIntegrationExecutor>,
    store: FleetStore,
    attempt: Attempt,
    cancel: watch::Receiver<bool>,
    deadline: Instant,
}
impl FencedHome {
    async fn gate(&self) -> Result<()> {
        check_cancel(&self.cancel)?;
        remaining(self.deadline, 120)?;
        self.store.ensure_current(&self.attempt).await
    }
    async fn input(
        &self,
        script: &str,
        input: Vec<u8>,
        timeout: Duration,
    ) -> Result<CommandResult> {
        self.gate().await?;
        let timeout = timeout.min(remaining(self.deadline, 3610)?);
        let mut cancel = self.cancel.clone();
        let (signal, forwarded) = watch::channel(*cancel.borrow());
        let run = self
            .home
            .execute_with_cancellation(script, input, timeout, forwarded);
        tokio::pin!(run);
        // Observe durable authority during the effect, including a run cancel
        // or lease loss that this process has not received through watch yet.
        let authority = async {
            loop {
                match tokio::time::timeout(
                    Duration::from_secs(1),
                    self.store.observe_current(&self.attempt),
                )
                .await
                {
                    Ok(Ok(())) => {}
                    Ok(Err(error)) => return error,
                    // A slow or contended observation is not authority loss:
                    // re-observe instead of aborting a healthy canonical command.
                    Err(_) => {}
                }
                tokio::time::sleep(Duration::from_millis(200)).await;
            }
        };
        tokio::pin!(authority);
        let reason = tokio::select! {
            biased;
            _ = async { let _ = cancel.wait_for(|value| *value).await; } => {
                Error::Conflict("fleet attempt cancellation requires supervised cleanup".into())
            },
            _ = tokio::time::sleep_until(self.deadline) => {
                Error::Host("fleet attempt deadline expired".into())
            },
            error = &mut authority => error,
            out = &mut run => {
                let out = out?;
                self.gate().await?;
                return Ok(out);
            },
        };
        let _ = signal.send(true);
        // Cancellation is a request to the owned transport, never permission
        // to drop its future while a canonical command may still be running.
        let _ = run.await;
        Err(Error::Host(format!(
            "home integration authority lost; effects uncertain and require reconciliation: {reason}"
        )))
    }
}
#[async_trait::async_trait]
impl IntegrationExecutor for FencedHome {
    async fn execute(&self, script: &str, timeout: Duration) -> Result<CommandResult> {
        self.input(script, Vec::new(), timeout).await
    }
}
struct RunContext {
    coordinator: Uuid,
    user: Uuid,
    machine: Uuid,
    repo: String,
    target_ref: String,
    verify: Vec<String>,
    timeout: u64,
    title: String,
    detail: String,
}
impl FleetRuntime {
    pub async fn execute_attempt(
        &self,
        threads: Threads,
        attempt: Attempt,
        mut cancel: watch::Receiver<bool>,
    ) -> Result<()> {
        let result = match self.store.awaiting_review(attempt.id, attempt.epoch).await {
            // An approved park resumes straight into integration: its worker
            // environment was destroyed before the person decided.
            Ok(true) => self.resume_attempt(&threads, &attempt, &mut cancel).await,
            Ok(false) => self.drive_attempt(&threads, &attempt, &mut cancel).await,
            Err(error) => Err(error),
        };
        if result.is_err() {
            // Stopping an admitted worker is allowed after cancellation or
            // expiry; that request is not remote process-join evidence.
            let c = self.pool.get().await?;
            let exists: bool = c
                .query_one(
                    "SELECT EXISTS(SELECT 1 FROM fleet_attempts WHERE id=$1 AND worker_thread=$1)",
                    &[&attempt.id],
                )
                .await?
                .get(0);
            drop(c);
            if exists && threads.stop_fleet_worker(attempt.id).await.is_err() {
                return Err(Error::Host(
                    "fleet worker stop is uncertain; supervised reconciliation required".into(),
                ));
            }
        }
        result
    }
    /// Integrate an approved park. Nothing accumulated in a worker survives it:
    /// the proposal and receipt are re-read from the attempt row, and the bundle
    /// they name still lives on the canonical home.
    async fn resume_attempt(
        &self,
        threads: &Threads,
        a: &Attempt,
        cancel: &mut watch::Receiver<bool>,
    ) -> Result<()> {
        let context = self.context(a).await?;
        let project = self.project(context.machine, &context.repo)?.clone();
        qualify_project(&project)?;
        let io = self.io_for(context.user).await?;
        let deadline = Instant::now() + Duration::from_secs(context.timeout);
        let (proposal, receipt) = self.store.parked_proposal(a).await?;
        let email = format!("{}@hearth.invalid", context.user.simple());
        let home = FencedHome {
            home: Arc::new(HomeIntegrationExecutor::new(
                threads.clone(),
                context.coordinator,
            )),
            store: self.store.clone(),
            attempt: a.clone(),
            cancel: cancel.clone(),
            deadline,
        };
        home.gate().await?;
        let integrator = Integrator::new(
            home.clone(),
            IntegrationTarget {
                repository: context.repo.clone(),
                target_ref: context.target_ref.clone(),
                artifact_root: project.artifact_root.clone(),
                author_name: io.login,
                author_email: email,
            },
        )?;
        self.integrate_received(
            a, &context, integrator, &proposal, &receipt, cancel, deadline,
        )
        .await
    }
    async fn context(&self, a: &Attempt) -> Result<RunContext> {
        self.store.ensure_current(a).await?;
        let c = self.pool.get().await?;
        let r=c.query_one("SELECT r.coordinator,r.started_by,r.machine_id,r.repo,r.target_ref,r.verify,r.timeout_secs,t.title,t.detail FROM fleet_runs r JOIN fleet_items i ON i.run_id=r.id JOIN machine_tasks t ON t.id=i.task_id WHERE r.id=$1 AND i.id=$2 AND t.id=$3",&[&a.run,&a.item,&a.task]).await?;
        let verify: Vec<String> = serde_json::from_value(r.get::<_, Value>(5))?;
        let timeout: i32 = r.get(6);
        if !(1..=86400).contains(&timeout)
            || verify.iter().any(|s| s.contains('\0'))
            || verify.is_empty()
            || verify.len() > 16
            || verify.iter().map(String::len).sum::<usize>() > 60000
        {
            return Err(Error::Invalid(
                "fleet run has unsupported verification or deadline bounds".into(),
            ));
        }
        Ok(RunContext {
            coordinator: r.get(0),
            user: r.get(1),
            machine: r.get(2),
            repo: r.get(3),
            target_ref: r.get(4),
            verify,
            timeout: timeout as u64,
            title: r.get(7),
            detail: r.get(8),
        })
    }
    async fn drive_attempt(
        &self,
        threads: &Threads,
        a: &Attempt,
        cancel: &mut watch::Receiver<bool>,
    ) -> Result<()> {
        let preflight: Result<_> = async {
            check_cancel(cancel)?;
            let context = self.context(a).await?;
            let project = self.project(context.machine, &context.repo)?.clone();
            qualify_project(&project)?;
            let mut io = self.io_for(context.user).await?;
            if io.max_output_bytes < CHUNK {
                return Err(Error::Invalid(
                    "qualified worker IO must retain a complete 1 MiB bundle chunk".into(),
                ));
            }
            let deadline = Instant::now() + Duration::from_secs(context.timeout);
            io.timeout_secs = io.timeout_secs.min(context.timeout);
            io.validate()?;
            self.client.qualify().await?;
            let home = FencedHome {
                home: Arc::new(HomeIntegrationExecutor::new(
                    threads.clone(),
                    context.coordinator,
                )),
                store: self.store.clone(),
                attempt: a.clone(),
                cancel: cancel.clone(),
                deadline,
            };
            let base = read_home_head(&home, &context.repo, &context.target_ref).await?;
            let seed_bundle = export_seed(&home, &project, a, &base).await?;
            home.gate().await?;
            Ok((context, project, io, deadline, home, base, seed_bundle))
        }
        .await;
        let (context, project, io, deadline, home, base, seed_bundle) = match preflight {
            Ok(ready) => ready,
            Err(error) => {
                // A reserved environment, stale lease or retained binding makes
                // this settlement refuse; the supervisor keeps that uncertainty.
                self.store.fail_preflight(a, &error.to_string()).await?;
                return Err(error);
            }
        };
        let owner = Ownership {
            attempt: a.id,
            epoch: a.epoch,
        };
        self.store
            .reserve_environment(a, "heartbox", &owner.name())
            .await?;
        self.store
            .bind_environment(a, &self.environment_binding(&project))
            .await?;
        // Persist the native machine identity before any remote create/start effect.
        let job = owner.attempt.to_string();
        self.store.record_create_job(a, &job).await?;
        check_cancel(cancel)?;
        self.store.ensure_current(a).await?;
        let created = self.client.create(project.machine, owner).await?;
        check_cancel(cancel)?;
        self.store.ensure_current(a).await?;
        self.lifecycle_intent(
            a,
            "environment.start.intent",
            json!({"resource":created.id}),
        )
        .await?;
        let resource = self
            .client
            .start_owned(project.machine, owner, &created.id)
            .await?;
        self.store
            .environment_ready(a, &job, &resource.id, &base)
            .await?;
        let target = SshTarget {
            addr: "127.0.0.1:1".parse().expect("constant address"),
            user: io.login.clone(),
            host_key: String::new(),
            certificate: String::new(),
        };
        let command = HeartboxCommand::new(
            a.clone(),
            self.store.clone(),
            self.client.clone(),
            project.machine,
            resource.id.clone(),
            io.clone(),
        )?;
        let email = format!("{}@hearth.invalid", context.user.simple());
        let workspace =
            WorkerWorkspace::new(a, &io.workdir, &base, &project.seed_head, &io.login, &email)?;
        workspace
            .initialize(
                &command,
                &target,
                seed_bundle,
                cancel,
                remaining(deadline, 120)?,
            )
            .await?;
        home.gate().await?;
        let task = format!(
            "Complete fleet task #{}: {}\n{}\n\nWork only within these repository scopes: {}. The immutable starting commit is {}. Commit all deliverable changes on your existing worker branch before finishing. Use Git identity name {:?}, email {:?} for commits. Keep build output ignored and leave no unexplained untracked files. Do not spawn other agents or mark the task closed; Hearth collects and verifies the proposal. Report completion only after the commit exists.",
            a.task,
            context.title,
            context.detail,
            a.paths.join(", "),
            base,
            io.login,
            email
        );
        let worker = threads.start_fleet_worker(a, &io.workdir, &task).await?;
        loop {
            home.gate().await?;
            match threads.fleet_worker_state(worker).await?.as_str() {
                "idle" => break,
                "running" | "waiting_approval" => {
                    pause(cancel, deadline, self.config.tick_secs).await?
                }
                _ => {
                    return Err(Error::Conflict(
                        "fleet worker has no successful completed run".into(),
                    ));
                }
            }
        }
        let collected = workspace
            .collect(&command, &target, cancel, remaining(deadline, 3600)?)
            .await?;
        let incoming = upload_proposal(&home, &project, a, &collected).await?;
        let proposal = Proposal {
            task: Some(a.task),
            attempt: a.id,
            epoch: a.epoch,
            base,
            head: collected.head,
            allowed_paths: a.paths.clone(),
        };
        let integrator = Integrator::new(
            home.clone(),
            IntegrationTarget {
                repository: context.repo.clone(),
                target_ref: context.target_ref.clone(),
                artifact_root: project.artifact_root.clone(),
                author_name: io.login,
                author_email: email,
            },
        )?;
        let receipt = integrator
            .receive_bundle(&proposal, &incoming, &collected.sha256)
            .await?;
        self.store.submit(a, &proposal, &receipt).await?;
        // A received immutable bundle is independent of worker lifetime. Stop
        // the VM before deletion; a command exit never proves descendants joined.
        threads.stop_fleet_worker(worker).await?;
        self.dispose_received(a, &project, owner, &resource.id, cancel, deadline)
            .await?;
        let require_review: bool = {
            let client = self.pool.get().await?;
            let row = client
                .query_one(
                    "SELECT require_review FROM fleet_runs WHERE id=$1",
                    &[&a.run],
                )
                .await?;
            row.get(0)
        };
        if require_review {
            // Gate before any integration row exists: a waiting proposal is
            // outside the per-repository busy set and blocks nothing.
            self.store.await_review(a).await?;
            return Ok(());
        }
        self.integrate_received(
            a, &context, integrator, &proposal, &receipt, cancel, deadline,
        )
        .await
    }
    async fn lifecycle_intent(&self, a: &Attempt, kind: &str, detail: Value) -> Result<()> {
        let mut c = self.pool.get().await?;
        let tx = c.transaction().await?;
        super::store::check_lease(&tx, a).await?;
        super::store::event(&tx, a.run, Some(a.id), kind, detail).await?;
        tx.commit().await?;
        Ok(())
    }
    async fn dispose_received(
        &self,
        a: &Attempt,
        project: &FleetProject,
        owner: Ownership,
        resource: &str,
        cancel: &mut watch::Receiver<bool>,
        deadline: Instant,
    ) -> Result<()> {
        self.store.ensure_current(a).await?;
        check_cancel(cancel)?;
        self.lifecycle_intent(a, "environment.stop.intent", json!({"resource":resource}))
            .await?;
        self.client
            .stop_owned(project.machine, owner, resource)
            .await?;
        loop {
            check_cancel(cancel)?;
            remaining(deadline, 120)?;
            let live = self
                .client
                .inspect_owned_live(project.machine, owner, resource)
                .await?
                .ok_or_else(|| {
                    Error::Host("worker vanished before a qualified stop observation".into())
                })?;
            if live.status == "stopped" {
                break;
            }
            pause(cancel, deadline, self.config.tick_secs).await?;
        }
        self.store.observe_stopped(a, resource).await?;
        self.store.begin_destroy(a).await?;
        check_cancel(cancel)?;
        remaining(deadline, 120)?;
        self.client
            .destroy_owned(project.machine, owner, resource)
            .await?;
        loop {
            check_cancel(cancel)?;
            remaining(deadline, 120)?;
            if self
                .client
                .inspect_owned_live(project.machine, owner, resource)
                .await?
                .is_none()
            {
                break;
            }
            pause(cancel, deadline, self.config.tick_secs).await?;
        }
        self.store.observe_destroyed(a).await
    }
    #[allow(clippy::too_many_arguments)]
    async fn integrate_received(
        &self,
        a: &Attempt,
        context: &RunContext,
        integrator: Integrator<FencedHome>,
        proposal: &Proposal,
        receipt: &super::integration::ArtifactReceipt,
        cancel: &mut watch::Receiver<bool>,
        deadline: Instant,
    ) -> Result<()> {
        let mut command = String::from("set -e\n");
        for check in &context.verify {
            command.push_str("(\n");
            command.push_str(check);
            command.push_str("\n)\n");
        }
        for _ in 0..3 {
            let (candidate, operation) = loop {
                check_cancel(cancel)?;
                self.store.ensure_current(a).await?;
                let candidate = integrator.prepare(proposal, receipt, a.epoch).await?;
                match self.store.prepare_integration(a, candidate.parent()).await {
                    Ok(operation) => break (candidate, operation),
                    Err(Error::Conflict(reason))
                        if reason == "repository already has an integration in progress" =>
                    {
                        pause(cancel, deadline, self.config.tick_secs).await?
                    }
                    Err(error) => return Err(error),
                }
            };
            let verification = Verification {
                script: command.clone(),
                timeout_secs: remaining(deadline, 3600)?.as_secs().max(1),
            };
            let checked = match integrator.verify_outcome(candidate, &verification).await? {
                VerificationOutcome::Verified(verified) => verified,
                VerificationOutcome::Rejected(rejected) => {
                    self.store
                        .fail_verification(a, operation, &rejected)
                        .await?;
                    return Err(Error::Conflict(
                        "fleet candidate failed verification; task remains open".into(),
                    ));
                }
            };
            self.store.verified(a,checked.candidate().commit(),json!({"status":0,"verification_sha256":checked.verification_sha256(),"log_sha256":checked.log_sha256(),"log_path":checked.log_path(),"candidate":checked.candidate(),"intent_path":checked.candidate().intent_path()})).await?;
            // A moved target observed before sending a publication mutation is
            // safe to supersede. A lost publication reply is never replayed.
            let before = integrator.reconcile(checked.candidate()).await?;
            if before.state == PublicationState::TargetMoved {
                self.store
                    .supersede_integration(a, operation, &before.observed_target)
                    .await?;
                continue;
            }
            if before.state == PublicationState::AlreadyPublished {
                if before.observed_target == checked.candidate().commit() {
                    return self.store.published(a, &before.observed_target).await;
                }
                return Err(Error::Host(
                    "candidate publication is not the exact verified target; reconcile history"
                        .into(),
                ));
            }
            let sent = integrator.publish(&checked, a.epoch).await;
            // Independent observation, never a mutation acknowledgement, decides
            // whether this exact verified commit is canonical.
            let observed = integrator.reconcile(checked.candidate()).await?;
            if observed.state == PublicationState::AlreadyPublished
                && observed.observed_target == checked.candidate().commit()
            {
                return self.store.published(a, &observed.observed_target).await;
            }
            sent?;
            return Err(Error::Host(
                "publication outcome is uncertain; do not replay the merge".into(),
            ));
        }
        Err(Error::Conflict("canonical target moved through three verified candidates; retry requires reconciliation".into()))
    }
}

async fn read_home_head(home: &FencedHome, repo: &str, target_ref: &str) -> Result<String> {
    path(repo)?;
    let script = format!(
        "{}\nWD={}\nREF={}\n{}\n{}",
        scripts::ENV,
        quote(repo),
        quote(target_ref),
        scripts::VIEW,
        scripts::READ_HEAD
    );
    let out = home.execute(&script, Duration::from_secs(30)).await?;
    checked_home(&out, "canonical HEAD inspection")?;
    let head = std::str::from_utf8(&out.stdout)
        .map_err(|_| Error::Host("canonical HEAD is not UTF-8".into()))?
        .trim()
        .to_owned();
    validate_hash(&head)?;
    Ok(head)
}
async fn export_seed(
    home: &FencedHome,
    project: &FleetProject,
    a: &Attempt,
    base: &str,
) -> Result<Vec<u8>> {
    let dir = format!(
        "{}/incoming/{}-e{}-seed",
        project.artifact_root.trim_end_matches('/'),
        a.id.simple(),
        a.epoch
    );
    path(&dir)?;
    let script = format!(
        "{}\nWD={}\nBASE={}\nSEED={}\nDIR={}\nLIMIT={}\n{}\n{}",
        scripts::ENV,
        quote(&project.repository),
        quote(base),
        quote(&project.seed_head),
        quote(&dir),
        MAX_BUNDLE_BYTES,
        scripts::VIEW,
        scripts::EXPORT_SEED
    );
    let out = home.execute(&script, Duration::from_secs(120)).await?;
    checked_home(&out, "canonical seed export")?;
    let text = std::str::from_utf8(&out.stdout)
        .map_err(|_| Error::Host("invalid seed export evidence".into()))?;
    let fields: Vec<_> = text.lines().collect();
    if fields.len() != 2 {
        return Err(Error::Host(
            "incomplete canonical seed export evidence".into(),
        ));
    }
    let (bytes, digest) = size_digest(fields[0], fields[1])?;
    let mut bundle = Vec::with_capacity(bytes);
    for part in 0..bytes.div_ceil(CHUNK) {
        let script = format!(
            "{}\nDIR={}\nBYTES={}\nSHA={}\nCHUNK={}\n{}",
            scripts::ENV,
            quote(&dir),
            bytes,
            quote(digest),
            part,
            scripts::READ_EXPORT
        );
        let out = home.execute(&script, Duration::from_secs(120)).await?;
        checked_home(&out, "canonical seed read")?;
        append_chunk(&mut bundle, out.stdout, bytes, part)?;
    }
    if sha(&bundle) != digest {
        return Err(Error::Host(
            "canonical seed bundle changed during transfer".into(),
        ));
    }
    Ok(bundle)
}
async fn upload_proposal(
    home: &FencedHome,
    project: &FleetProject,
    a: &Attempt,
    collected: &CollectedProposal,
) -> Result<String> {
    let dir = format!("{}/incoming", project.artifact_root.trim_end_matches('/'));
    path(&dir)?;
    let file = format!("{dir}/{}-e{}.bundle", a.id.simple(), a.epoch);
    let script = format!(
        "{}\nDIR={}\nFILE={}\nBYTES={}\nSHA={}\n{}",
        scripts::ENV,
        quote(&dir),
        quote(&file),
        collected.bundle.len(),
        quote(&collected.sha256),
        scripts::RECEIVE
    );
    let out = home
        .input(&script, collected.bundle.clone(), Duration::from_secs(120))
        .await?;
    checked_home(&out, "canonical proposal receipt")?;
    if out.stdout != b"received\n" {
        return Err(Error::Host(
            "canonical proposal receipt is incomplete".into(),
        ));
    }
    Ok(file)
}
fn qualify_project(project: &FleetProject) -> Result<()> {
    path(&project.repository)?;
    path(&project.artifact_root)?;
    Ok(())
}
fn path(value: &str) -> Result<()> {
    if !value.starts_with('/')
        || value == "/"
        || value.len() > 4096
        || value.chars().any(char::is_control)
        || value.split('/').any(|p| p == "." || p == "..")
    {
        return Err(Error::Invalid(
            "fleet requires a normalized absolute execution path".into(),
        ));
    }
    Ok(())
}
fn sha(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}
fn size_digest<'a>(size: &str, digest: &'a str) -> Result<(usize, &'a str)> {
    let bytes = size
        .trim()
        .parse::<usize>()
        .map_err(|_| Error::Host("invalid bundle size".into()))?;
    if bytes == 0
        || bytes > MAX_BUNDLE_BYTES
        || digest.len() != 64
        || !digest
            .bytes()
            .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
    {
        return Err(Error::Host(
            "bundle integrity evidence exceeds its bounds".into(),
        ));
    }
    Ok((bytes, digest))
}
fn append_chunk(bundle: &mut Vec<u8>, part: Vec<u8>, total: usize, index: usize) -> Result<()> {
    let expected = CHUNK.min(total.saturating_sub(index * CHUNK));
    if part.len() != expected || bundle.len() != index * CHUNK {
        return Err(Error::Host(
            "binary bundle chunk is incomplete or out of order".into(),
        ));
    }
    bundle.extend_from_slice(&part);
    Ok(())
}
fn checked_worker(out: &crate::sshexec::Output, stage: &str) -> Result<()> {
    if out.completion_uncertain() || out.dropped > 0 {
        return Err(Error::Host(format!(
            "{stage} outcome is uncertain; do not replay"
        )));
    }
    if out.status != Some(0) {
        return Err(Error::Conflict(format!(
            "{stage} failed with retained worker evidence"
        )));
    }
    Ok(())
}
fn checked_home(out: &CommandResult, stage: &str) -> Result<()> {
    if out.status != Some(0) {
        return Err(Error::Conflict(format!(
            "{stage} failed; inspect retained canonical evidence"
        )));
    }
    Ok(())
}
fn check_cancel(cancel: &watch::Receiver<bool>) -> Result<()> {
    if *cancel.borrow() || cancel.has_changed().is_err() {
        return Err(Error::Conflict(
            "fleet attempt cancellation requires supervised cleanup".into(),
        ));
    }
    Ok(())
}
fn remaining(deadline: Instant, max: u64) -> Result<Duration> {
    let left = deadline.saturating_duration_since(Instant::now());
    if left.is_zero() {
        return Err(Error::Host(
            "fleet attempt deadline expired; effects require reconciliation".into(),
        ));
    }
    Ok(left.min(Duration::from_secs(max)))
}
async fn pause(cancel: &mut watch::Receiver<bool>, deadline: Instant, tick: u64) -> Result<()> {
    check_cancel(cancel)?;
    let duration = remaining(deadline, tick.max(1))?;
    tokio::select! {_=tokio::time::sleep(duration)=>{},_=cancel.changed()=>{check_cancel(cancel)?;}}
    check_cancel(cancel)
}

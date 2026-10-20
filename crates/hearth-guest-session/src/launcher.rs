use crate::*;
use crate::{
    bootstrap::{artifacts, key},
    rootfs, systemd,
};
use std::{
    collections::HashMap,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use tokio::{
    io::AsyncReadExt,
    process::{Child, ChildStderr, ChildStdin, ChildStdout},
    sync::{Mutex, OwnedSemaphorePermit, Semaphore, watch},
    task::JoinHandle,
    time::{Instant, timeout},
};

struct Inner {
    _owner_lock: std::fs::File,
    config: RootConfig,
    config_path: PathBuf,
    authority: Mutex<Supervisor>,
    permits: Arc<Semaphore>,
    completions: Mutex<HashMap<uuid::Uuid, CompletionSlot>>,
    boot_id: uuid::Uuid,
    attestor: Option<crate::root_receipts::RootAttestor>,
    lifecycle: Mutex<crate::lifecycle_store::LifecycleStore>,
}
type Completion = Option<Result<ExitReport, ()>>;
struct CompletionSlot {
    handle: SessionHandle,
    uid: u32,
    receiver: watch::Receiver<Completion>,
    transport: watch::Receiver<Option<Result<(), ()>>>,
}
pub(crate) struct TransportCompletion {
    service: RootService,
    sender: watch::Sender<Option<Result<(), ()>>>,
    finished: bool,
}
impl TransportCompletion {
    pub(crate) async fn complete(mut self, report: &ExitReport) -> LaunchResult<()> {
        self.service.persist_completed(report).await?;
        self.sender
            .send(Some(Ok(())))
            .map_err(|_| LaunchError::CleanupUncertain)?;
        self.finished = true;
        Ok(())
    }
}
impl Drop for TransportCompletion {
    fn drop(&mut self) {
        if !self.finished {
            let _ = self.sender.send(Some(Err(())));
        }
    }
}

#[derive(Clone)]
pub struct RootService {
    inner: Arc<Inner>,
}
pub struct ManagedSession {
    pub input: Option<ChildStdin>,
    pub output: Option<ChildStdout>,
    pub ready: BootstrapReady,
    service: RootService,
    peer_uid: u32,
    stop: watch::Sender<bool>,
    task: Option<JoinHandle<LaunchResult<ExitReport>>>,
    transport: Option<TransportCompletion>,
}
impl RootService {
    pub async fn open(path: &Path) -> LaunchResult<Self> {
        Self::open_inner(path, None).await
    }
    pub(crate) async fn open_inner(path: &Path, receipt_key: Option<&Path>) -> LaunchResult<Self> {
        let config = rootfs::config(path)?;
        let attestor = receipt_key
            .map(|key| {
                crate::root_receipts::RootAttestor::open(
                    key,
                    config.machine,
                    &config.issuer_public_key,
                )
            })
            .transpose()?;
        let boot_id = crate::root_receipts::boot_id()?;
        if std::fs::read_to_string("/proc/1/comm")?.trim() != "systemd"
            || !Path::new("/sys/fs/cgroup/cgroup.controllers").is_file()
        {
            return Err(LaunchError::Unqualified(
                "systemd PID1 and cgroupv2 required",
            ));
        }
        config.validate_layout()?;
        use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
        let owner_lock = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW)
            .open(config.state_root.join("owner.lock"))?;
        if !owner_lock.metadata()?.is_file()
            || owner_lock.metadata()?.uid() != 0
            || owner_lock.metadata()?.mode() & 0o077 != 0
        {
            return Err(LaunchError::Invalid("root owner lock"));
        }
        owner_lock
            .try_lock()
            .map_err(|_| LaunchError::Invalid("existing root service refused"))?;
        let control_socket = config.runtime_root.join("control.sock");
        if control_socket.exists() {
            use std::os::unix::fs::FileTypeExt;
            let metadata = std::fs::symlink_metadata(&control_socket)?;
            if !metadata.file_type().is_socket() || metadata.uid() != 0 {
                return Err(LaunchError::Invalid("stale control socket ownership"));
            }
            std::fs::remove_file(control_socket)?;
        }
        let mut lifecycle = crate::lifecycle_store::LifecycleStore::open(&config.state_root)?;
        let snapshot_path = config.state_root.join("snapshot.json");
        let mut authority = if snapshot_path.exists() {
            let snapshot: Snapshot =
                serde_json::from_slice(&rootfs::read_root(&snapshot_path, 32 * 1024 * 1024)?)
                    .map_err(|_| LaunchError::Invalid("root snapshot"))?;
            Supervisor::restore(
                config.machine,
                key(&config)?,
                artifacts(&config),
                Limits::default(),
                snapshot,
            )?
        } else {
            Supervisor::new(
                config.machine,
                key(&config)?,
                artifacts(&config),
                Limits::default(),
            )?
        };
        let pending: Vec<_> = authority
            .snapshot()
            .records
            .into_iter()
            .filter(|r| {
                r.status != Status::Stopped
                    || !lifecycle.complete(&SessionHandle {
                        thread: r.claims.binding.thread,
                        run: r.claims.binding.run,
                        epoch: r.claims.binding.epoch,
                    })
            })
            .collect();
        rootfs::atomic_snapshot(&config.state_root, &authority.snapshot())?;
        for record in pending {
            let binding = &record.claims.binding;
            let handle = SessionHandle {
                thread: binding.thread,
                run: binding.run,
                epoch: binding.epoch,
            };
            lifecycle.register(binding, boot_id)?;
            if authority.status(&handle)? != Status::Stopped {
                authority.request_stop(&handle, StopReason::Shutdown)?;
            }
            rootfs::atomic_snapshot(&config.state_root, &authority.snapshot())?;
            let mut proof = if systemd::stop(&config, &handle, path).await.is_ok() {
                systemd::cleanup(&config, &handle).await?
            } else {
                CleanupReport {
                    cgroup_empty: false,
                    leader_reaped: false,
                    ipc_closed: false,
                }
            };
            if proof.cgroup_empty
                && proof.leader_reaped
                && proof.ipc_closed
                && systemd::reset(&config, &handle, path).await.is_err()
            {
                proof = CleanupReport {
                    cgroup_empty: false,
                    leader_reaped: false,
                    ipc_closed: false,
                };
            }
            let status = authority.acknowledge_stopped(&handle, proof.clone())?;
            rootfs::atomic_snapshot(&config.state_root, &authority.snapshot())?;
            if status != Status::Stopped {
                return Err(LaunchError::CleanupUncertain);
            }
            lifecycle.stopped(&ExitReport {
                handle: handle.clone(),
                unit: systemd::unit(&handle),
                status,
                local_exit: None,
                stderr_bytes: 0,
                cleanup: proof,
            })?;
            let request = systemd::request_dir(&config, &handle);
            if request.exists() {
                std::fs::remove_dir_all(request)?;
            }
        }
        Ok(Self {
            inner: Arc::new(Inner {
                _owner_lock: owner_lock,
                config,
                config_path: path.to_path_buf(),
                authority: Mutex::new(authority),
                permits: Arc::new(Semaphore::new(4)),
                completions: Mutex::new(HashMap::new()),
                boot_id,
                attestor,
                lifecycle: Mutex::new(lifecycle),
            }),
        })
    }
    pub(crate) fn config(&self) -> &RootConfig {
        &self.inner.config
    }
    pub(crate) fn attestor(&self) -> Option<&crate::root_receipts::RootAttestor> {
        self.inner.attestor.as_ref()
    }
    pub(crate) fn lifecycle(&self) -> &Mutex<crate::lifecycle_store::LifecycleStore> {
        &self.inner.lifecycle
    }
    pub(crate) async fn active_binding(
        &self,
        peer_uid: u32,
        handle: &SessionHandle,
    ) -> LaunchResult<LaunchBinding> {
        let mut authority = self.inner.authority.lock().await;
        authority.authorize(peer_uid, handle, rootfs::now()?)?;
        authority
            .snapshot()
            .records
            .into_iter()
            .find(|r| {
                r.claims.binding.thread == handle.thread()
                    && r.claims.binding.run == handle.run()
                    && r.claims.binding.epoch == handle.epoch()
            })
            .map(|r| r.claims.binding)
            .ok_or_else(|| Error::UnknownSession.into())
    }
    pub(crate) async fn persist_completed(&self, report: &ExitReport) -> LaunchResult<()> {
        self.lifecycle().lock().await.stopped(report)
    }
    pub async fn launch(
        &self,
        peer_uid: u32,
        lease: SignedLease,
        document: serde_json::Value,
    ) -> LaunchResult<ManagedSession> {
        self.launch_inner(peer_uid, lease, document, false).await
    }
    pub(crate) async fn launch_serviced(
        &self,
        peer_uid: u32,
        lease: SignedLease,
        document: serde_json::Value,
    ) -> LaunchResult<ManagedSession> {
        self.launch_inner(peer_uid, lease, document, true).await
    }
    async fn launch_inner(
        &self,
        peer_uid: u32,
        lease: SignedLease,
        document: serde_json::Value,
        serviced: bool,
    ) -> LaunchResult<ManagedSession> {
        let config = self.config();
        let binding = &lease.claims.binding;
        let installed = config
            .artifacts
            .iter()
            .find(|a| a.artifact == binding.artifact)
            .ok_or(LaunchError::Invalid("installed artifact missing"))?;
        let profile = ResourceProfile::for_installed(installed)?;
        self.lifecycle().lock().await.ensure_capacity(binding)?;
        let permit = self
            .inner
            .permits
            .clone()
            .try_acquire_owned()
            .map_err(|_| LaunchError::Invalid("active session limit"))?;
        {
            let authority = self.inner.authority.lock().await;
            authority.verify(peer_uid, &lease, rootfs::now()?)?;
        }
        let mut bundle = if installed.bundle.is_some() {
            Some(VerifiedBundle::open(installed)?)
        } else {
            None
        };
        rootfs::account(binding)?;
        let workspace = rootfs::workspace(binding)?;
        use std::os::unix::fs::MetadataExt;
        let workspace_metadata = workspace.metadata()?;
        let body =
            serde_json::to_vec(&document).map_err(|_| LaunchError::Invalid("launch document"))?;
        if body.len() > rootfs::MAX_DOCUMENT {
            return Err(LaunchError::Invalid("launch document bound"));
        }
        {
            let completions = self.inner.completions.lock().await;
            if let Some(previous) = completions.get(&binding.thread) {
                let unit_done = matches!(previous.receiver.borrow().as_ref(),Some(Ok(report)) if report.status==Status::Stopped && report.cleanup.cgroup_empty && report.cleanup.leader_reaped && report.cleanup.ipc_closed);
                let transport_done = matches!(previous.transport.borrow().as_ref(), Some(Ok(())));
                if !unit_done || !transport_done {
                    return Err(LaunchError::CleanupUncertain);
                }
            }
        }
        // Refusal happens before admission, so an existing unit creates no cleanup claim.
        systemd::absent(
            config,
            &SessionHandle {
                thread: binding.thread,
                run: binding.run,
                epoch: binding.epoch,
            },
        )
        .await?;
        let handle = {
            let mut authority = self.inner.authority.lock().await;
            let handle = authority.admit(peer_uid, &lease, rootfs::now()?)?;
            rootfs::atomic_snapshot(&config.state_root, &authority.snapshot())?;
            handle
        };
        let (completion, receiver) = watch::channel(None);
        let (transport_sender, transport_receiver) =
            watch::channel(if serviced { None } else { Some(Ok(())) });
        let transport = if serviced {
            Some(TransportCompletion {
                service: self.clone(),
                sender: transport_sender,
                finished: false,
            })
        } else {
            None
        };
        self.inner.completions.lock().await.insert(
            handle.thread(),
            CompletionSlot {
                handle: handle.clone(),
                uid: peer_uid,
                receiver,
                transport: transport_receiver,
            },
        );
        // These owners must outlive startup errors until stop/finish reconciles PID1.
        let mut native = None;
        let mut gateway = None;
        let started = async {
            self.lifecycle()
                .lock()
                .await
                .register(binding, self.inner.boot_id)?;
            if bundle.is_some() {
                let state = PreparedNativeState::prepare(
                    rootfs::state_parent(binding)?,
                    binding.run,
                    binding.uid,
                )?;
                native = Some(crate::native_mount::HeldNative {
                    bundle: bundle
                        .take()
                        .ok_or(LaunchError::Invalid("held native bundle missing"))?,
                    state,
                });
            }
            if self.attestor().is_some() {
                gateway = Some(
                    crate::native_gateway::ManagedGateway::start(
                        self.clone(),
                        peer_uid,
                        handle.clone(),
                    )
                    .await?,
                );
            }
            let (child, ready) = self
                .start(
                    peer_uid,
                    lease.clone(),
                    &handle,
                    &body,
                    workspace_metadata.dev(),
                    workspace_metadata.ino(),
                    profile,
                    native.as_ref(),
                    gateway.as_ref().map(|gateway| gateway.socket()),
                )
                .await?;
            Ok::<_, LaunchError>((child, ready))
        }
        .await;
        let (mut child, ready) = match started {
            Ok(value) => value,
            Err(error) => {
                if let Some(gateway) = gateway.take() {
                    let _ = gateway.stop_and_join().await;
                }
                let _ = self.stop(peer_uid, &handle, StopReason::Shutdown).await;
                let finished = self.finish(&handle, None, 0).await;
                let _ = completion.send(Some(
                    finished
                        .as_ref()
                        .map(|report| report.clone())
                        .map_err(|_| ()),
                ));
                return Err(error);
            }
        };
        let input = child.stdin.take();
        let output = child.stdout.take();
        let stderr = child
            .stderr
            .take()
            .ok_or(LaunchError::Invalid("unit stderr"))?;
        let (stop, stop_rx) = watch::channel(false);
        let service = self.clone();
        let run_handle = handle.clone();
        let task = tokio::spawn(async move {
            let result = service
                .monitor(
                    peer_uid, run_handle, child, stop_rx, stderr, permit, native, gateway, serviced,
                )
                .await;
            let _ = completion.send(Some(
                result.as_ref().map(|report| report.clone()).map_err(|_| ()),
            ));
            result
        });
        Ok(ManagedSession {
            input,
            output,
            ready,
            service: self.clone(),
            peer_uid,
            stop,
            task: Some(task),
            transport,
        })
    }
    #[allow(clippy::too_many_arguments)]
    async fn start(
        &self,
        peer_uid: u32,
        lease: SignedLease,
        handle: &SessionHandle,
        body: &[u8],
        workspace_device: u64,
        workspace_inode: u64,
        profile: ResourceProfile,
        native: Option<&crate::native_mount::HeldNative>,
        gateway_socket: Option<&Path>,
    ) -> LaunchResult<(Child, BootstrapReady)> {
        let config = self.config();
        systemd::absent(config, handle).await?;
        let handoff = PathBuf::from(format!(
            "/run/hearth-provider-test-credentials-{}-e{}",
            handle.run().simple(),
            handle.epoch()
        ));
        if handoff.exists() {
            return Err(LaunchError::Invalid("existing credential state refused"));
        }
        let request = systemd::request_dir(config, handle);
        if !request.exists() {
            rootfs::mkdir_root(
                &request,
                if gateway_socket.is_some() {
                    0o711
                } else {
                    0o700
                },
            )?;
        }
        let request_meta = rootfs::root_dir(&request)?.metadata()?;
        if request_meta.uid() != 0 || request_meta.mode() & 0o022 != 0 {
            return Err(LaunchError::Invalid("root request directory required"));
        }
        let envelope = serde_json::to_vec(&AdmissionEnvelope {
            observed_peer_uid: peer_uid,
            lease: lease.clone(),
            workspace_device,
            workspace_inode,
            native_admission: native.map(|held| held.admission()).transpose()?,
            gateway_socket_override: gateway_socket.map(Path::to_path_buf),
        })
        .map_err(|_| LaunchError::Invalid("lease encode"))?;
        rootfs::write_exclusive(&request, "lease.json", &envelope, 0o600, None)?;
        rootfs::write_exclusive(&request, "active-lease.json", &envelope, 0o600, None)?;
        rootfs::write_exclusive(&request, "launch.json", body, 0o600, None)?;
        let remaining = lease
            .claims
            .expires_at
            .checked_sub(rootfs::now()?)
            .ok_or(LaunchError::Contract(Error::Expired))?;
        let mut child = systemd::command(
            config,
            handle,
            remaining,
            &self.inner.config_path,
            profile,
            native,
        )?
        .spawn()?;
        let ready = async {
            let until = Instant::now() + Duration::from_secs(profile.startup_seconds);
            loop {
                if child.try_wait()?.is_some() {
                    return Err(LaunchError::UnitFailed);
                }
                if rootfs::now()? >= lease.claims.expires_at || Instant::now() >= until {
                    return Err(LaunchError::Timeout);
                }
                let ready = request.join("ready.json");
                if ready.exists() {
                    let ready: BootstrapReady =
                        serde_json::from_slice(&rootfs::read_root(&ready, 8192)?)
                            .map_err(|_| LaunchError::Invalid("bootstrap ready"))?;
                    if &ready.handle != handle {
                        return Err(LaunchError::Invalid("bootstrap ready scope"));
                    }
                    systemd::acknowledged(config, handle, lease.claims.sequence).await?;
                    return Ok(ready);
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        }
        .await;
        match ready {
            Ok(ready) => {
                if let Err(error) = self.lifecycle().lock().await.ready(handle, &ready) {
                    let _ = child.kill().await;
                    let _ = child.wait().await;
                    return Err(error);
                }
                Ok((child, ready))
            }
            Err(error) => {
                let _ = child.kill().await;
                let _ = child.wait().await;
                Err(error)
            }
        }
    }
    pub async fn renew(
        &self,
        peer_uid: u32,
        handle: &SessionHandle,
        lease: SignedLease,
    ) -> LaunchResult<()> {
        let config = self.config();
        {
            let mut authority = self.inner.authority.lock().await;
            authority.renew(peer_uid, handle, &lease, rootfs::now()?)?;
            rootfs::atomic_snapshot(&config.state_root, &authority.snapshot())?;
        }
        let request = systemd::request_dir(config, handle);
        let name = format!("active-{}.tmp", uuid::Uuid::new_v4().simple());
        let admitted: AdmissionEnvelope = serde_json::from_slice(&rootfs::read_root(
            &request.join("lease.json"),
            rootfs::MAX_DOCUMENT,
        )?)
        .map_err(|_| LaunchError::Invalid("initial admission document"))?;
        let bytes = serde_json::to_vec(&AdmissionEnvelope {
            observed_peer_uid: peer_uid,
            lease: lease.clone(),
            workspace_device: admitted.workspace_device,
            workspace_inode: admitted.workspace_inode,
            native_admission: admitted.native_admission.clone(),
            gateway_socket_override: admitted.gateway_socket_override.clone(),
        })
        .map_err(|_| LaunchError::Invalid("renew encode"))?;
        let path = rootfs::write_exclusive(&request, &name, &bytes, 0o600, None)?;
        std::fs::rename(path, request.join("active-lease.json"))?;
        if let Err(error) = systemd::acknowledged(config, handle, lease.claims.sequence).await {
            let _ = self.stop(peer_uid, handle, StopReason::Shutdown).await;
            return Err(error);
        }
        Ok(())
    }
    pub async fn stop(
        &self,
        peer_uid: u32,
        handle: &SessionHandle,
        reason: StopReason,
    ) -> LaunchResult<()> {
        let config = self.config();
        {
            let mut authority = self.inner.authority.lock().await;
            let snapshot = authority.snapshot();
            let record = snapshot
                .records
                .iter()
                .find(|r| r.claims.binding.thread == handle.thread())
                .ok_or(Error::UnknownSession)?;
            if record.claims.binding.uid.get() != peer_uid {
                return Err(Error::WrongPeer.into());
            }
            authority.request_stop(handle, reason)?;
            rootfs::atomic_snapshot(&config.state_root, &authority.snapshot())?;
        }
        systemd::stop(config, handle, &self.inner.config_path).await
    }
    async fn completion_receiver(
        &self,
        peer_uid: u32,
        handle: &SessionHandle,
    ) -> LaunchResult<(
        watch::Receiver<Completion>,
        watch::Receiver<Option<Result<(), ()>>>,
    )> {
        let completions = self.inner.completions.lock().await;
        let slot = completions
            .get(&handle.thread())
            .ok_or(Error::UnknownSession)?;
        if slot.uid != peer_uid {
            return Err(Error::WrongPeer.into());
        }
        if &slot.handle != handle {
            return Err(Error::StaleEpoch.into());
        }
        Ok((slot.receiver.clone(), slot.transport.clone()))
    }
    async fn completed(
        mut receiver: watch::Receiver<Completion>,
        mut transport: watch::Receiver<Option<Result<(), ()>>>,
    ) -> LaunchResult<ExitReport> {
        loop {
            let completed = receiver.borrow().clone();
            match completed {
                Some(Ok(report))
                    if report.status == Status::Stopped
                        && report.cleanup.cgroup_empty
                        && report.cleanup.leader_reaped
                        && report.cleanup.ipc_closed =>
                {
                    loop {
                        let state = *transport.borrow();
                        match state {
                            Some(Ok(())) => return Ok(report),
                            Some(Err(())) => return Err(LaunchError::CleanupUncertain),
                            None => {}
                        }
                        transport
                            .changed()
                            .await
                            .map_err(|_| LaunchError::CleanupUncertain)?;
                    }
                }
                Some(_) => return Err(LaunchError::CleanupUncertain),
                None => {}
            }
            receiver
                .changed()
                .await
                .map_err(|_| LaunchError::CleanupUncertain)?;
        }
    }
    /// Owner-authenticated completion; raw stream EOF never substitutes for this receipt.
    /// Missing completion after daemon recovery requires reconciliation, never presumed success.
    pub async fn wait_stopped(
        &self,
        peer_uid: u32,
        handle: &SessionHandle,
    ) -> LaunchResult<ExitReport> {
        // Only a fully persisted monitor+transport report survives daemon restart.
        let retained = self.lifecycle().lock().await.record(peer_uid, handle)?;
        if let Some(report) = retained.completed {
            return Ok(report);
        }
        let (receiver, transport) = self.completion_receiver(peer_uid, handle).await?;
        let report = timeout(
            Duration::from_secs(25),
            Self::completed(receiver, transport),
        )
        .await
        .map_err(|_| LaunchError::Timeout)??;
        self.persist_completed(&report).await?;
        Ok(report)
    }
    pub async fn stop_and_wait(
        &self,
        peer_uid: u32,
        handle: &SessionHandle,
        reason: StopReason,
    ) -> LaunchResult<ExitReport> {
        let retained = self.lifecycle().lock().await.record(peer_uid, handle)?;
        if let Some(report) = retained.completed {
            return Ok(report);
        }
        let (receiver, transport) = self.completion_receiver(peer_uid, handle).await?;
        let report = timeout(Duration::from_secs(25), async {
            let running = { receiver.borrow().is_none() };
            if running {
                match self.stop(peer_uid, handle, reason).await {
                    Ok(()) | Err(LaunchError::Contract(Error::NotActive)) => {}
                    Err(error) => return Err(error),
                }
            }
            Self::completed(receiver, transport).await
        })
        .await
        .map_err(|_| LaunchError::Timeout)??;
        self.persist_completed(&report).await?;
        Ok(report)
    }
    #[allow(clippy::too_many_arguments)]
    async fn monitor(
        &self,
        peer_uid: u32,
        handle: SessionHandle,
        mut child: Child,
        mut stop: watch::Receiver<bool>,
        mut stderr: ChildStderr,
        _permit: OwnedSemaphorePermit,
        native: Option<crate::native_mount::HeldNative>,
        mut gateway: Option<crate::native_gateway::ManagedGateway>,
        serviced: bool,
    ) -> LaunchResult<ExitReport> {
        let mut tick = tokio::time::interval(Duration::from_millis(100));
        let mut stopping = false;
        let mut stderr_bytes = 0u64;
        let mut stderr_open = true;
        let mut buffer = [0u8; 8192];
        let status = loop {
            tokio::select! {
                status=child.wait()=>break status?,
                read=stderr.read(&mut buffer),if stderr_open=>{match read{Ok(0)|Err(_)=>stderr_open=false,Ok(n)=>stderr_bytes=stderr_bytes.saturating_add(n as u64)}},
                changed=stop.changed(),if !stopping=>{if changed.is_err()||*stop.borrow(){stopping=true;let _=self.stop(peer_uid,&handle,StopReason::TransportLost).await;}},
                _=tick.tick(),if !stopping=>{
                    let permitted={let mut authority=self.inner.authority.lock().await;let result=authority.authorize(peer_uid,&handle,rootfs::now()?);if result.is_err(){let _=rootfs::atomic_snapshot(&self.config().state_root,&authority.snapshot());}result};
                    if permitted.is_err(){stopping=true;let _=self.stop(peer_uid,&handle,StopReason::LeaseExpired).await;}
                }
            }
        };
        if stderr_open {
            timeout(Duration::from_secs(3), async {
                loop {
                    let n = stderr.read(&mut buffer).await?;
                    if n == 0 {
                        break;
                    }
                    stderr_bytes = stderr_bytes.saturating_add(n as u64);
                }
                Ok::<_, std::io::Error>(())
            })
            .await
            .map_err(|_| LaunchError::CleanupUncertain)??;
        }
        if let Some(gateway) = gateway.take() {
            gateway.stop_and_join().await?;
        }
        let result = self.finish(&handle, status.code(), stderr_bytes).await;
        if !serviced
            && let Ok(report) = &result
            && report.status == Status::Stopped
        {
            self.persist_completed(report).await?;
        }
        drop(native);
        result
    }
    async fn finish(
        &self,
        handle: &SessionHandle,
        local_exit: Option<i32>,
        stderr_bytes: u64,
    ) -> LaunchResult<ExitReport> {
        {
            let mut authority = self.inner.authority.lock().await;
            if authority.status(handle)? == Status::Active {
                authority.request_stop(handle, StopReason::Completed)?;
            }
            rootfs::atomic_snapshot(&self.config().state_root, &authority.snapshot())?;
        }
        let mut proof = if systemd::owned_or_absent(self.config(), handle, &self.inner.config_path)
            .await
            .is_ok()
        {
            systemd::cleanup(self.config(), handle).await?
        } else {
            CleanupReport {
                cgroup_empty: false,
                leader_reaped: false,
                ipc_closed: false,
            }
        };
        if proof.cgroup_empty
            && proof.leader_reaped
            && proof.ipc_closed
            && systemd::reset(self.config(), handle, &self.inner.config_path)
                .await
                .is_err()
        {
            proof = CleanupReport {
                cgroup_empty: false,
                leader_reaped: false,
                ipc_closed: false,
            };
        }
        let status = {
            let mut authority = self.inner.authority.lock().await;
            let status = authority.acknowledge_stopped(handle, proof.clone())?;
            rootfs::atomic_snapshot(&self.config().state_root, &authority.snapshot())?;
            status
        };
        if status == Status::Stopped {
            let request = systemd::request_dir(self.config(), handle);
            if request.exists() {
                std::fs::remove_dir_all(request)?;
            }
        }
        Ok(ExitReport {
            handle: handle.clone(),
            unit: systemd::unit(handle),
            status,
            local_exit,
            stderr_bytes,
            cleanup: proof,
        })
    }
}
impl ManagedSession {
    pub(crate) fn take_transport_completion(&mut self) -> Option<TransportCompletion> {
        self.transport.take()
    }
    pub async fn shutdown(&self) -> LaunchResult<()> {
        self.service
            .stop(self.peer_uid, &self.ready.handle, StopReason::Cancelled)
            .await
    }
    pub async fn join(mut self) -> LaunchResult<ExitReport> {
        self.input.take();
        let mut task = self
            .task
            .take()
            .ok_or(LaunchError::Invalid("session already joined"))?;
        match timeout(Duration::from_secs(70), &mut task).await {
            Ok(result) => result.map_err(|_| LaunchError::CleanupUncertain)?,
            Err(_) => {
                let _ = self
                    .service
                    .stop(self.peer_uid, &self.ready.handle, StopReason::Shutdown)
                    .await;
                task.abort();
                let _ = task.await;
                Err(LaunchError::CleanupUncertain)
            }
        }
    }
}
impl Drop for ManagedSession {
    fn drop(&mut self) {
        let _ = self.stop.send(true);
    }
}

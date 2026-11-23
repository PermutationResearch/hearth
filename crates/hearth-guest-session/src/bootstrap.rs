use crate::*;
use crate::{notify, rootfs, systemd};
use ed25519_dalek::VerifyingKey;
use std::os::unix::fs::{FileTypeExt, MetadataExt};
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::AsyncWriteExt;
use tokio::net::TcpListener;
use tokio::process::{Child, Command};
use tokio::sync::{Semaphore, watch};
use tokio::task::JoinSet;
use tokio::time::timeout;

pub(crate) fn key(config: &RootConfig) -> LaunchResult<VerifyingKey> {
    let bytes: [u8; 32] = config
        .issuer_public_key
        .as_slice()
        .try_into()
        .map_err(|_| LaunchError::Invalid("issuer key"))?;
    VerifyingKey::from_bytes(&bytes).map_err(|_| LaunchError::Invalid("issuer key"))
}
pub(crate) fn artifacts(config: &RootConfig) -> Vec<Artifact> {
    config
        .artifacts
        .iter()
        .map(|a| a.artifact.clone())
        .collect()
}
fn document(
    mut value: serde_json::Value,
    binding: &LaunchBinding,
    provider: &str,
    gateway: &str,
) -> LaunchResult<serde_json::Value> {
    let text = |key: &str| value.get(key).and_then(|v| v.as_str());
    if value["version"] != 1
        || text("provider") != Some(provider)
        || text("workspace") != Some(binding.workspace.as_str())
        || text("stateDirectory") != Some(binding.state_directory.as_str())
    {
        return Err(LaunchError::Invalid("launch document scope"));
    }
    let b = &value["binding"];
    for (name, id) in [
        ("person", binding.person),
        ("machine", binding.machine),
        ("thread", binding.thread),
        ("run", binding.run),
    ] {
        if b[name].as_str() != Some(id.to_string().as_str()) {
            return Err(LaunchError::Invalid("launch binding identity"));
        }
    }
    if b["modelRoute"].as_str() != Some(binding.model_route.as_str()) {
        return Err(LaunchError::Invalid("managed model route binding"));
    }
    if b["epoch"].as_u64() != Some(binding.epoch)
        || b["policyDigest"].as_str() != Some(format!("sha256:{}", binding.policy_sha256).as_str())
    {
        return Err(LaunchError::Invalid("launch binding policy"));
    }
    let token = value["gateway"]["token"]
        .as_str()
        .ok_or(LaunchError::Invalid("gateway grant missing"))?;
    if token.is_empty() || token.len() > 8192 {
        return Err(LaunchError::Invalid("gateway grant bounds"));
    }
    value["gateway"]["url"] = serde_json::Value::String(gateway.into());
    Ok(value)
}
async fn bridge(
    socket: PathBuf,
    uid: u32,
    setpriv: PathBuf,
    launcher: PathBuf,
    mut stop: watch::Receiver<bool>,
) -> LaunchResult<(String, tokio::task::JoinHandle<LaunchResult<()>>)> {
    let parent = socket
        .parent()
        .ok_or(LaunchError::Invalid("fixed gateway socket"))?;
    let _ = rootfs::root_dir(parent)?;
    let metadata = std::fs::symlink_metadata(&socket)?;
    if !metadata.file_type().is_socket() || metadata.uid() != uid || metadata.mode() & 0o077 != 0 {
        return Err(LaunchError::Invalid(
            "protected per-session gateway socket required",
        ));
    }
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("http://{}", listener.local_addr()?);
    let task = tokio::spawn(async move {
        let permits = Arc::new(Semaphore::new(8));
        let mut transfers = JoinSet::new();
        let mut cleanup_failed = false;
        loop {
            tokio::select! {
                changed=stop.changed()=>{if changed.is_err()||*stop.borrow(){break;}},
                accepted=listener.accept()=>{
                    let Ok((tcp,_))=accepted else{break};
                    let Ok(permit)=permits.clone().try_acquire_owned()else{continue};
                    let socket=socket.clone();
                    let setpriv=setpriv.clone();
                    let launcher=launcher.clone();
                    let stop=stop.clone();
                    transfers.spawn(async move{
                        let _permit=permit;
                        gateway_transfer(tcp, socket, uid, setpriv, launcher, stop).await
                    });
                },
                joined=transfers.join_next(),if !transfers.is_empty()=>{
                    if !matches!(joined, Some(Ok(Ok(())))) { cleanup_failed = true; }
                },
            }
        }
        let drained = timeout(Duration::from_secs(10), async {
            while let Some(joined) = transfers.join_next().await {
                if !matches!(joined, Ok(Ok(()))) {
                    cleanup_failed = true;
                }
            }
        })
        .await;
        if drained.is_err() {
            transfers.abort_all();
            while transfers.join_next().await.is_some() {}
            return Err(LaunchError::CleanupUncertain);
        }
        if cleanup_failed {
            return Err(LaunchError::CleanupUncertain);
        }
        Ok(())
    });
    Ok((url, task))
}

async fn gateway_transfer(
    tcp: tokio::net::TcpStream,
    socket: PathBuf,
    uid: u32,
    setpriv: PathBuf,
    launcher: PathBuf,
    mut stop: watch::Receiver<bool>,
) -> LaunchResult<()> {
    let uid_arg = uid.to_string();
    let socket_arg = socket
        .to_str()
        .ok_or(LaunchError::Invalid("gateway socket path encoding"))?;
    let mut child = Command::new(setpriv)
        .args([
            "--reuid",
            &uid_arg,
            "--regid",
            &uid_arg,
            "--clear-groups",
            "--no-new-privs",
            "--bounding-set=-all",
            "--inh-caps=-all",
            "--ambient-caps=-all",
            "--",
        ])
        .arg(launcher)
        .args(["gateway-relay", "--socket", socket_arg, "--uid", &uid_arg])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .env_clear()
        .spawn()?;
    let mut stdin = child
        .stdin
        .take()
        .ok_or(LaunchError::Invalid("gateway relay stdin"))?;
    let mut stdout = child
        .stdout
        .take()
        .ok_or(LaunchError::Invalid("gateway relay stdout"))?;
    let (mut tcp_read, mut tcp_write) = tcp.into_split();
    let pump = async {
        let upload = async {
            tokio::io::copy(&mut tcp_read, &mut stdin).await?;
            stdin.shutdown().await
        };
        let download = async {
            tokio::io::copy(&mut stdout, &mut tcp_write).await?;
            tcp_write.shutdown().await
        };
        tokio::try_join!(upload, download)?;
        Ok::<(), std::io::Error>(())
    };
    tokio::pin!(pump);
    let result = tokio::select! {
        changed = stop.changed() => {
            let _ = changed;
            terminate_and_reap(&mut child).await?;
            return Ok(());
        }
        result = timeout(Duration::from_secs(120), &mut pump) => result,
    };
    match result {
        Ok(Ok(())) => match timeout(Duration::from_secs(2), child.wait()).await {
            Ok(Ok(_status)) => Ok(()),
            Ok(Err(error)) => Err(error.into()),
            Err(_) => {
                terminate_and_reap(&mut child).await?;
                Err(LaunchError::CleanupUncertain)
            }
        },
        Ok(Err(_)) | Err(_) => {
            terminate_and_reap(&mut child).await?;
            Ok(())
        }
    }
}

async fn terminate_and_reap(child: &mut Child) -> LaunchResult<()> {
    if child.try_wait()?.is_none() {
        child.start_kill()?;
    }
    match timeout(Duration::from_secs(2), child.wait()).await {
        Ok(Ok(_)) => Ok(()),
        Ok(Err(error)) => Err(error.into()),
        Err(_) => Err(LaunchError::CleanupUncertain),
    }
}
/// Runs only as the fixed root-owned PID1 service entrypoint, never on the control host.
pub async fn bootstrap() -> LaunchResult<()> {
    rootfs::require_root()?;
    let credentials = PathBuf::from(
        std::env::var_os("CREDENTIALS_DIRECTORY")
            .ok_or(LaunchError::Invalid("systemd credentials required"))?,
    );
    let config = rootfs::bootstrap_config(&credentials.join("hearth-config.json"))?;
    let envelope: AdmissionEnvelope = serde_json::from_slice(&rootfs::read_root(
        &credentials.join("hearth-lease.json"),
        rootfs::MAX_DOCUMENT,
    )?)
    .map_err(|_| LaunchError::Invalid("admission credential"))?;
    let mut authority = Supervisor::new(
        config.machine,
        key(&config)?,
        artifacts(&config),
        Limits::default(),
    )?;
    let handle = authority.admit(envelope.observed_peer_uid, &envelope.lease, rootfs::now()?)?;
    let binding = &envelope.lease.claims.binding;
    let installed = config
        .artifacts
        .iter()
        .find(|a| a.artifact == binding.artifact)
        .ok_or(LaunchError::Invalid("installed artifact missing"))?;
    installed.identity()?;
    if installed.bundle.is_some() != envelope.native_admission.is_some() {
        return Err(LaunchError::Invalid("native admission shape mismatch"));
    }
    rootfs::account(binding)?;
    let cwd = rootfs::workspace(binding)?;
    let cwd_meta = cwd.metadata()?;
    if cwd_meta.dev() != envelope.workspace_device || cwd_meta.ino() != envelope.workspace_inode {
        return Err(LaunchError::Invalid("admitted workspace inode changed"));
    }
    let native = if installed.bundle.is_some() {
        Some(crate::native_mount::verify(installed, &envelope, &handle)?)
    } else {
        rootfs::create_state(binding)?;
        None
    };
    let launch: serde_json::Value = serde_json::from_slice(&rootfs::read_root(
        &credentials.join("hearth-launch.json"),
        rootfs::MAX_DOCUMENT,
    )?)
    .map_err(|_| LaunchError::Invalid("launch credential"))?;
    let (bridge_stop, bridge_rx) = watch::channel(false);
    let (gateway_url, bridge_task) = bridge(
        envelope.resolved_gateway_socket(&config)?,
        binding.uid.get(),
        config.setpriv.path.clone(),
        config.bootstrap.path.clone(),
        bridge_rx,
    )
    .await?;
    let outcome = run_payload(
        &config,
        &envelope,
        &handle,
        &mut authority,
        cwd,
        installed,
        launch,
        gateway_url,
        native.as_ref(),
    )
    .await;
    let _ = bridge_stop.send(true);
    let bridge_result = match bridge_task.await {
        Ok(result) => result,
        Err(_) => Err(LaunchError::CleanupUncertain),
    };
    // Exiting PID1's main process triggers KillMode=control-group for remaining descendants.
    outcome?;
    bridge_result
}

#[allow(clippy::too_many_arguments)]
async fn run_payload(
    config: &RootConfig,
    envelope: &AdmissionEnvelope,
    handle: &SessionHandle,
    authority: &mut Supervisor,
    cwd: std::fs::File,
    installed: &InstalledArtifact,
    launch: serde_json::Value,
    gateway_url: String,
    native: Option<&crate::native_mount::MountedNative>,
) -> LaunchResult<()> {
    let binding = &envelope.lease.claims.binding;
    let cwd_meta = cwd.metadata()?;
    let mut launch = document(launch, binding, &installed.provider, &gateway_url)?;
    let execution = if let Some(native) = native {
        launch = native
            .bundle
            .bind_launch_document(&binding.artifact, launch)?;
        launch["stateDirectory"] =
            serde_json::Value::String(native.state_path.to_string_lossy().into_owned());
        &native.installed
    } else {
        installed
    };
    let launch_bytes =
        serde_json::to_vec(&launch).map_err(|_| LaunchError::Invalid("launch encode"))?;
    if launch_bytes.len()
        > if native.is_some() {
            16 * 1024
        } else {
            rootfs::MAX_DOCUMENT
        }
    {
        return Err(LaunchError::Invalid("final launch credential bound"));
    }
    let private = PathBuf::from(format!(
        "/run/hearth-provider-test-credentials-{}-e{}",
        binding.run.simple(),
        binding.epoch
    ));
    let _ = rootfs::root_dir(&private)?;
    std::os::unix::fs::chown(&private, Some(0), Some(binding.uid.get()))?;
    let file = rootfs::write_exclusive(
        &private,
        "launch.json",
        &launch_bytes,
        0o440,
        Some(binding.uid.get()),
    )?;
    notify::deadline(
        envelope.lease.claims.expires_at,
        envelope.lease.claims.sequence,
        true,
    )?;
    let uid = binding.uid.get().to_string();
    let mut child = Command::new(&config.setpriv.path)
        .args([
            "--reuid",
            &uid,
            "--regid",
            &uid,
            "--clear-groups",
            "--no-new-privs",
            "--bounding-set=-all",
            "--inh-caps=-all",
            "--ambient-caps=-all",
            "--",
        ])
        .arg(&execution.executable)
        .args(&execution.arguments)
        .arg("--launch-credential")
        .arg(&file)
        .current_dir(rootfs::fd_path(&cwd))
        .env_clear()
        .env("HOME", format!("/home/{}", binding.login))
        .env("USER", &binding.login)
        .env("LOGNAME", &binding.login)
        .env("PATH", "/usr/bin:/bin")
        .env("LANG", "C.UTF-8")
        .envs(crate::read_proxy_env(std::path::Path::new(
            crate::EGRESS_ENV,
        )))
        .stdin(Stdio::inherit())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit())
        .kill_on_drop(true)
        .spawn()?;
    // cwd's descriptor remains alive across Command::spawn's exec handshake.
    drop(cwd);
    let ready = BootstrapReady {
        handle: handle.clone(),
        workspace_device: cwd_meta.dev(),
        workspace_inode: cwd_meta.ino(),
        payload_pid: child.id().ok_or(LaunchError::Invalid("payload PID"))?,
        payload_start_time: payload_start_time(
            child.id().ok_or(LaunchError::Invalid("payload PID"))?,
        )?,
        gateway_url,
    };
    let result = supervise(config, envelope, handle, authority, &mut child, &ready).await;
    if !matches!(child.try_wait(), Ok(Some(_))) {
        let _ = child.kill().await;
        let _ = child.wait().await;
    }
    result
}

async fn supervise(
    config: &RootConfig,
    envelope: &AdmissionEnvelope,
    handle: &SessionHandle,
    authority: &mut Supervisor,
    child: &mut tokio::process::Child,
    ready: &BootstrapReady,
) -> LaunchResult<()> {
    rootfs::write_exclusive(
        &systemd::request_dir(config, handle),
        "ready.json",
        &serde_json::to_vec(ready).map_err(|_| LaunchError::Invalid("ready encode"))?,
        0o600,
        None,
    )?;
    let mut current_sequence = envelope.lease.claims.sequence;
    let mut tick = tokio::time::interval(Duration::from_millis(100));
    loop {
        tokio::select! {
            status = child.wait() => {
                return if status?.success() { Ok(()) } else { Err(LaunchError::UnitFailed) };
            },
            _ = tick.tick() => {
                let active: AdmissionEnvelope = serde_json::from_slice(&rootfs::read_root(
                    &systemd::request_dir(config, handle).join("active-lease.json"), rootfs::MAX_DOCUMENT,
                )?).map_err(|_| LaunchError::Invalid("active lease document"))?;
                if active.workspace_device != envelope.workspace_device || active.workspace_inode != envelope.workspace_inode || active.native_admission!=envelope.native_admission {
                    return Err(LaunchError::Invalid("renewed workspace inode changed"));
                }
                if active.lease.claims.sequence != current_sequence {
                    authority.renew(active.observed_peer_uid, handle, &active.lease, rootfs::now()?)?;
                    notify::deadline(active.lease.claims.expires_at, active.lease.claims.sequence, false)?;
                    current_sequence = active.lease.claims.sequence;
                }
                authority.authorize(envelope.observed_peer_uid, handle, rootfs::now()?)?;
            }
        }
    }
}

fn payload_start_time(pid: u32) -> LaunchResult<String> {
    use std::io::Read;
    let mut bytes = Vec::new();
    std::fs::File::open(format!("/proc/{pid}/stat"))?
        .take(65537)
        .read_to_end(&mut bytes)?;
    if bytes.len() > 65536 {
        return Err(LaunchError::Invalid("payload stat bound"));
    }
    let text =
        std::str::from_utf8(&bytes).map_err(|_| LaunchError::Invalid("payload stat encoding"))?;
    let fields = text
        .rsplit_once(") ")
        .ok_or(LaunchError::Invalid("payload stat framing"))?
        .1;
    let start = fields
        .split_whitespace()
        .nth(19)
        .filter(|value| !value.is_empty() && value.bytes().all(|b| b.is_ascii_digit()))
        .ok_or(LaunchError::Invalid("payload start time"))?;
    Ok(start.into())
}

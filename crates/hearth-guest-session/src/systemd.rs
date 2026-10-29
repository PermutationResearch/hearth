use crate::*;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;
use tokio::io::AsyncReadExt;
use tokio::process::Command;
use tokio::time::{Instant, timeout};

pub(crate) fn unit(handle: &SessionHandle) -> String {
    format!(
        "hearth-provider-test-{}-e{}.service",
        handle.run().simple(),
        handle.epoch()
    )
}
pub(crate) fn credential_dir(handle: &SessionHandle) -> PathBuf {
    PathBuf::from(format!(
        "/run/hearth-provider-test-credentials-{}-e{}",
        handle.run().simple(),
        handle.epoch()
    ))
}
pub(crate) fn request_dir(config: &RootConfig, handle: &SessionHandle) -> PathBuf {
    config.runtime_root.join(format!(
        "request-{}-e{}",
        handle.run().simple(),
        handle.epoch()
    ))
}
async fn control(config: &RootConfig, args: &[&str]) -> LaunchResult<(bool, String)> {
    let mut child = Command::new(&config.systemctl.path)
        .args(args)
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()?;
    let mut output = child
        .stdout
        .take()
        .ok_or(LaunchError::Invalid("control stdout"))?
        .take(32769);
    let mut bytes = Vec::new();
    let result = timeout(Duration::from_secs(5), async {
        let (read, status) = tokio::join!(output.read_to_end(&mut bytes), child.wait());
        read?;
        let status = status?;
        Ok::<_, std::io::Error>(status.success())
    })
    .await;
    let success = match result {
        Ok(result) => result?,
        Err(_) => {
            let _ = child.kill().await;
            let _ = child.wait().await;
            return Err(LaunchError::Timeout);
        }
    };
    if bytes.len() > 32768 {
        return Err(LaunchError::Invalid("control response bound"));
    }
    Ok((
        success,
        String::from_utf8(bytes).map_err(|_| LaunchError::Invalid("control response"))?,
    ))
}
pub(crate) async fn absent(config: &RootConfig, handle: &SessionHandle) -> LaunchResult<()> {
    let name = unit(handle);
    let (_, load) = control(config, &["show", "--property=LoadState", "--value", &name]).await?;
    if load.trim() != "not-found" {
        return Err(LaunchError::Invalid("existing unit refused"));
    }
    Ok(())
}
pub(crate) fn command(
    config: &RootConfig,
    handle: &SessionHandle,
    lease_seconds: u64,
    config_path: &Path,
    profile: ResourceProfile,
    native: Option<&crate::native_mount::HeldNative>,
) -> LaunchResult<Command> {
    if lease_seconds < 3 {
        return Err(LaunchError::Invalid("insufficient launch lease"));
    }
    let request = request_dir(config, handle);
    let mut command = Command::new(&config.systemd_run.path);
    command
        .args(["--quiet", "--wait", "--pipe", "--service-type=notify"])
        .arg(format!("--unit={}", unit(handle)));
    for property in [
        "User=root",
        "NotifyAccess=main",
        "Group=root",
        "KillMode=control-group",
        "KillSignal=SIGKILL",
        "ProtectControlGroups=yes",
        "NoNewPrivileges=yes",
        "PrivateNetwork=yes",
        "PrivateTmp=yes",
        "ProtectProc=invisible",
        "UMask=0077",
        "Slice=system.slice",
    ] {
        command.arg(format!("--property={property}"));
    }
    for property in [
        format!("TasksMax={}", profile.tasks_max),
        format!("MemoryMax={}", u64::from(profile.memory_mib) * 1024 * 1024),
        format!("CPUQuota={}%", profile.cpu_percent),
        format!("TimeoutStopSec={}s", profile.stop_seconds),
    ] {
        command.arg(format!("--property={property}"));
    }
    if let Some(native) = native {
        for property in native.properties(handle) {
            command.arg(format!("--property={property}"));
        }
    }
    command.arg("--property=RuntimeMaxSec=1s");
    command.arg(format!(
        "--property=TimeoutStartSec={}s",
        (lease_seconds - 1).min(profile.startup_seconds)
    ));
    command
        .arg(format!(
            "--property=RuntimeDirectory=hearth-provider-test-credentials-{}-e{}",
            handle.run().simple(),
            handle.epoch()
        ))
        .arg("--property=RuntimeDirectoryMode=0750");
    for (id, path) in [
        ("hearth-lease.json", request.join("lease.json")),
        ("hearth-launch.json", request.join("launch.json")),
        ("hearth-config.json", config_path.to_path_buf()),
    ] {
        let path = path
            .to_str()
            .ok_or(LaunchError::Invalid("credential path"))?;
        if path.bytes().any(|b| b.is_ascii_whitespace() || b == b':') {
            return Err(LaunchError::Invalid("credential path syntax"));
        }
        command.arg(format!("--property=LoadCredential={id}:{path}"));
    }
    command
        .arg("--")
        .arg(&config.bootstrap.path)
        .arg("bootstrap")
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    Ok(command)
}
fn property<'a>(text: &'a str, name: &str) -> LaunchResult<&'a str> {
    text.lines()
        .find_map(|line| line.strip_prefix(name).and_then(|s| s.strip_prefix('=')))
        .ok_or(LaunchError::Invalid("missing unit property"))
}
fn provenance_path(path: &Path) -> LaunchResult<&str> {
    let text = path
        .to_str()
        .filter(|value| {
            value.starts_with('/')
                && !value.is_empty()
                && value.len() <= 4096
                && value
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"/._-".contains(&b))
        })
        .ok_or(LaunchError::Invalid(
            "unambiguous PID1 provenance path required",
        ))?;
    Ok(text)
}
fn unique_property<'a>(text: &'a str, name: &str) -> LaunchResult<&'a str> {
    let prefix = format!("{name}=");
    let mut values = text.lines().filter_map(|line| line.strip_prefix(&prefix));
    let value = values.next().ok_or(LaunchError::CleanupUncertain)?;
    if values.next().is_some() {
        return Err(LaunchError::CleanupUncertain);
    }
    Ok(value)
}
/// Only PID1-configured executable and protected credential-source provenance
/// permit adopting/signalling an existing unit. A name or spawn request is not ownership.
pub(crate) async fn owned_or_absent(
    config: &RootConfig,
    handle: &SessionHandle,
    config_path: &Path,
) -> LaunchResult<bool> {
    let name = unit(handle);
    let (_, state) = control(
        config,
        &[
            "show",
            "--property=LoadState,Transient,FragmentPath,DropInPaths,User,ExecStart",
            &name,
        ],
    )
    .await?;
    if unique_property(&state, "LoadState")? == "not-found" {
        return Ok(false);
    }
    let fragment = PathBuf::from(format!("/run/systemd/transient/{name}"));
    let bootstrap = provenance_path(&config.bootstrap.path)?;
    let prefix =
        format!("{{ path={bootstrap} ; argv[]={bootstrap} bootstrap ; ignore_errors=no ; ");
    let execution = unique_property(&state, "ExecStart")?;
    let tail = execution
        .strip_prefix(&prefix)
        .and_then(|value| value.strip_suffix(" }"));
    if unique_property(&state, "LoadState")? != "loaded"
        || unique_property(&state, "Transient")? != "yes"
        || unique_property(&state, "User")? != "root"
        || !unique_property(&state, "DropInPaths")?.is_empty()
        || unique_property(&state, "FragmentPath")? != provenance_path(&fragment)?
        || tail.is_none_or(|value| value.contains('{') || value.contains('}'))
    {
        return Err(LaunchError::CleanupUncertain);
    }
    // systemctl v255 cannot format LoadCredential's a(ss). PID1 writes the
    // effective sources into its root-owned transient fragment; no drop-ins allowed.
    let bytes = match rootfs::read_root(&fragment, 65536) {
        Ok(bytes) => bytes,
        Err(LaunchError::Io(error)) if error.kind() == std::io::ErrorKind::NotFound => {
            let (_, load) = control(config, &["show", "--property=LoadState", &name]).await?;
            if unique_property(&load, "LoadState")? == "not-found" {
                return Ok(false);
            }
            return Err(LaunchError::CleanupUncertain);
        }
        Err(error) => return Err(error),
    };
    let text = std::str::from_utf8(&bytes).map_err(|_| LaunchError::CleanupUncertain)?;
    let mut actual = Vec::new();
    for line in text.lines() {
        if let Some(value) = line.strip_prefix("LoadCredential=") {
            if value.is_empty() {
                actual.clear();
            } else {
                actual.push(value.to_owned());
            }
        }
        if line.starts_with("LoadCredentialEncrypted=")
            || line.starts_with("ImportCredential=")
            || line.starts_with("SetCredential=")
            || line.starts_with("SetCredentialEncrypted=")
        {
            return Err(LaunchError::CleanupUncertain);
        }
    }
    let request = request_dir(config, handle);
    let mut expected = vec![
        format!(
            "hearth-lease.json:{}",
            provenance_path(&request.join("lease.json"))?
        ),
        format!(
            "hearth-launch.json:{}",
            provenance_path(&request.join("launch.json"))?
        ),
        format!("hearth-config.json:{}", provenance_path(config_path)?),
    ];
    actual.sort();
    expected.sort();
    if actual != expected {
        return Err(LaunchError::CleanupUncertain);
    }
    Ok(true)
}
pub(crate) async fn stop(
    config: &RootConfig,
    handle: &SessionHandle,
    config_path: &Path,
) -> LaunchResult<()> {
    if !owned_or_absent(config, handle, config_path).await? {
        return Ok(());
    }
    let name = unit(handle);
    let _ = control(
        config,
        &["kill", "--kill-whom=all", "--signal=SIGKILL", &name],
    )
    .await;
    let _ = control(config, &["stop", &name]).await?;
    Ok(())
}
/// Acknowledges PID1 processing the main bootstrap's bounded signed-lease notification.
pub(crate) async fn acknowledged(
    config: &RootConfig,
    handle: &SessionHandle,
    sequence: u64,
) -> LaunchResult<()> {
    let name = unit(handle);
    let expected = format!("hearth-lease-sequence:{sequence}");
    for _ in 0..3 {
        let (ok, text) = control(
            config,
            &["show", "--property=StatusText,ActiveState", &name],
        )
        .await?;
        if ok
            && property(&text, "StatusText")? == expected
            && property(&text, "ActiveState")? == "active"
        {
            return Ok(());
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    Err(LaunchError::UnitFailed)
}
pub(crate) async fn cleanup(
    config: &RootConfig,
    handle: &SessionHandle,
) -> LaunchResult<CleanupReport> {
    let name = unit(handle);
    let expected = format!("/system.slice/{name}");
    let until = Instant::now() + Duration::from_secs(7);
    loop {
        let (_, state) = control(
            config,
            &[
                "show",
                "--property=LoadState,ActiveState,MainPID,ControlGroup",
                &name,
            ],
        )
        .await?;
        let load = property(&state, "LoadState")?;
        let gone = load == "not-found";
        let cg = property(&state, "ControlGroup").unwrap_or("");
        if !cg.is_empty() && cg != expected {
            return Err(LaunchError::Invalid("unexpected process cgroup"));
        }
        let active = property(&state, "ActiveState").unwrap_or("inactive");
        let main = property(&state, "MainPID").unwrap_or("0");
        let path = PathBuf::from("/sys/fs/cgroup").join(expected.trim_start_matches('/'));
        let empty = if path.exists() {
            let events = std::fs::read_to_string(path.join("cgroup.events"))?;
            let procs = std::fs::read_to_string(path.join("cgroup.procs"))?;
            events.lines().any(|line| line == "populated 0") && procs.trim().is_empty()
        } else {
            gone || matches!(active, "inactive" | "failed")
        };
        let reaped = main == "0" && (gone || matches!(active, "inactive" | "failed"));
        if empty && reaped {
            return Ok(CleanupReport {
                cgroup_empty: true,
                leader_reaped: true,
                ipc_closed: true,
            });
        }
        if Instant::now() >= until {
            return Ok(CleanupReport {
                cgroup_empty: empty,
                leader_reaped: reaped,
                ipc_closed: empty && reaped,
            });
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}
pub(crate) async fn reset(
    config: &RootConfig,
    handle: &SessionHandle,
    config_path: &Path,
) -> LaunchResult<()> {
    if !owned_or_absent(config, handle, config_path).await? {
        return Ok(());
    }
    let name = unit(handle);
    let _ = control(config, &["reset-failed", &name]).await?;
    Ok(())
}

//! Only the root bootstrap (the unit MainPID) can extend its PID1 timeout.
use crate::rootfs;
use crate::*;
use std::{
    os::unix::{
        fs::{FileTypeExt, MetadataExt},
        net::UnixDatagram,
    },
    path::PathBuf,
    time::Duration,
};

pub(crate) fn deadline(expires_at: u64, sequence: u64, ready: bool) -> LaunchResult<()> {
    let socket = PathBuf::from(
        std::env::var_os("NOTIFY_SOCKET")
            .ok_or(LaunchError::Unqualified("PID1 notify socket required"))?,
    );
    if !socket.is_absolute() {
        return Err(LaunchError::Unqualified(
            "protected pathname PID1 notify socket required",
        ));
    }
    let parent = socket
        .parent()
        .ok_or(LaunchError::Invalid("PID1 notify socket parent"))?;
    let _ = rootfs::root_dir(parent)?;
    let meta = std::fs::symlink_metadata(&socket)?;
    if !meta.file_type().is_socket() || meta.uid() != 0 {
        return Err(LaunchError::Invalid(
            "root-owned PID1 notify socket required",
        ));
    }
    let remaining = expires_at
        .checked_sub(rootfs::now()?)
        .and_then(|n| n.checked_sub(1))
        .filter(|n| *n > 0)
        .ok_or(LaunchError::Contract(Error::Expired))?;
    let readiness = if ready { "READY=1\n" } else { "" };
    let message = format!(
        "{readiness}EXTEND_TIMEOUT_USEC={}\nSTATUS=hearth-lease-sequence:{sequence}",
        remaining * 1_000_000
    );
    let sender = UnixDatagram::unbound()?;
    sender.set_write_timeout(Some(Duration::from_secs(1)))?;
    sender.connect(socket)?;
    if sender.send(message.as_bytes())? != message.len() {
        return Err(LaunchError::Invalid("truncated PID1 notification"));
    }
    Ok(())
}

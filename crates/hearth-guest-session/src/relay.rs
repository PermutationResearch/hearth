use crate::rootfs;
use crate::*;
use rustix::fs::{OFlags, fcntl_getfl, fcntl_setfl};
use std::os::fd::AsFd;
use std::os::unix::fs::{FileTypeExt, MetadataExt};
use std::path::Path;
use std::time::Duration;
use tokio::io::AsyncWriteExt;
use tokio::net::UnixStream;
use tokio::net::unix::pipe;

/// Pipe registration changes the shared open-file-description flags even on a duplicate.
/// Preserve and restore them on all success/error paths, without touching borrowed raw FDs.
struct OriginalFlags<T: AsFd> {
    fd: T,
    flags: OFlags,
}
impl<T: AsFd> OriginalFlags<T> {
    fn capture(fd: T) -> LaunchResult<Self> {
        let flags = fcntl_getfl(&fd).map_err(std::io::Error::from)?;
        Ok(Self { fd, flags })
    }
}
impl<T: AsFd> Drop for OriginalFlags<T> {
    fn drop(&mut self) {
        let _ = fcntl_setfl(&self.fd, self.flags);
    }
}
/// Fixed per-person SSH stdio relay. Kernel credentials remain the daemon's identity source.
/// Stdio must be pipes (as supplied by SSH); terminals/nonpipes fail closed. No blocking stdin worker is spawned.
pub async fn relay(socket: &Path) -> LaunchResult<()> {
    relay_socket(socket, 0, 0, false, Duration::from_secs(35)).await
}

/// Per-session native gateway relay. The caller is the admitted session UID;
/// the socket owner check and root peer check preserve the root gateway boundary.
pub async fn gateway_relay(socket: &Path, uid: u32) -> LaunchResult<()> {
    if uid == 0 {
        return Err(LaunchError::Invalid(
            "nonroot gateway relay identity required",
        ));
    }
    relay_socket(socket, uid, 0, true, Duration::from_secs(120)).await
}

async fn relay_socket(
    socket: &Path,
    owner_uid: u32,
    peer_uid: u32,
    private: bool,
    response_timeout: Duration,
) -> LaunchResult<()> {
    let parent = socket
        .parent()
        .ok_or(LaunchError::Invalid("fixed root socket"))?;
    let _ = rootfs::traversable_root_dir(parent)?;
    let metadata = std::fs::symlink_metadata(socket)?;
    if metadata.uid() != owner_uid
        || !metadata.file_type().is_socket()
        || (private && metadata.mode() & 0o077 != 0)
    {
        return Err(LaunchError::Invalid("protected relay socket required"));
    }
    let stream = UnixStream::connect(socket).await?;
    if stream.peer_cred()?.uid() != peer_uid {
        return Err(LaunchError::Invalid("root gateway peer required"));
    }
    let input = OriginalFlags::capture(std::io::stdin())?;
    let output = OriginalFlags::capture(std::io::stdout())?;
    // Safe constructors own duplicated descriptors and validate FIFO kind/access before use.
    // Unlike generic AsyncFd registration, this requires no caller-provided unsafe proof.
    let mut pipe_input = pipe::Receiver::from_owned_fd(input.fd.as_fd().try_clone_to_owned()?)?;
    let mut pipe_output = pipe::Sender::from_owned_fd(output.fd.as_fd().try_clone_to_owned()?)?;
    let (mut reader, mut writer) = stream.into_split();
    let mut upstream = tokio::spawn(async move {
        tokio::io::copy(&mut pipe_input, &mut writer).await?;
        writer.shutdown().await?;
        Ok::<_, std::io::Error>(())
    });
    let mut downstream = tokio::spawn(async move {
        tokio::io::copy(&mut reader, &mut pipe_output).await?;
        pipe_output.shutdown().await?;
        Ok::<_, std::io::Error>(())
    });
    let (input_finished, result) =
        tokio::select! {result=&mut upstream=>(true,result),result=&mut downstream=>(false,result)};
    let result = result
        .map_err(|_| LaunchError::CleanupUncertain)
        .and_then(|r| r.map_err(LaunchError::from));
    if input_finished && result.is_ok() {
        match tokio::time::timeout(response_timeout, &mut downstream).await {
            Ok(result) => result.map_err(|_| LaunchError::CleanupUncertain)??,
            Err(_) => {
                downstream.abort();
                let _ = downstream.await;
                return Err(LaunchError::Timeout);
            }
        }
    } else if input_finished {
        downstream.abort();
        let _ = downstream.await;
    } else {
        upstream.abort();
        let _ = upstream.await;
    }
    result?;
    Ok(())
}

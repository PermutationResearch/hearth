//! Root-owned per-session HTTP gateway. Every accepted request is parsed and
//! signed by the root supervisor before it reaches the configured upstream.
use crate::*;
use std::{
    os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt},
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{UnixListener, UnixStream},
    sync::{Semaphore, watch},
    task::JoinSet,
    time::timeout,
};

const MAX_REQUEST_LINE: usize = 4096;
const MAX_HEADERS: usize = 128;
const MAX_HEADER_BYTES: usize = 64 * 1024;
const MAX_BODY_BYTES: usize = 8 * 1024 * 1024;
const MAX_CONNECTIONS: usize = 8;
const HEADER_TIMEOUT: Duration = Duration::from_secs(5);
const CONNECTION_TIMEOUT: Duration = Duration::from_secs(120);

impl AdmissionEnvelope {
    /// Resolves only the protected local mapping; untrusted launch JSON is never consulted.
    pub fn resolved_gateway_socket(&self, config: &RootConfig) -> LaunchResult<PathBuf> {
        if self.lease.claims.binding.machine != config.machine {
            return Err(Error::WrongMachine.into());
        }
        match &self.gateway_socket_override {
            None => Ok(config.gateway_socket.clone()),
            Some(path) => {
                let expected = crate::systemd::request_dir(
                    config,
                    &SessionHandle {
                        thread: self.lease.claims.binding.thread,
                        run: self.lease.claims.binding.run,
                        epoch: self.lease.claims.binding.epoch,
                    },
                )
                .join("gateway.sock");
                if path != &expected {
                    return Err(LaunchError::Invalid("per-session root gateway mapping"));
                }
                let parent = rootfs::root_dir(
                    path.parent()
                        .ok_or(LaunchError::Invalid("gateway socket parent"))?,
                )?;
                let _ = parent;
                let metadata = std::fs::symlink_metadata(path)?;
                if !metadata.file_type().is_socket()
                    || metadata.uid() != self.lease.claims.binding.uid.get()
                    || metadata.mode() & 0o077 != 0
                {
                    return Err(LaunchError::Invalid(
                        "protected per-session gateway socket required",
                    ));
                }
                Ok(path.clone())
            }
        }
    }
}

pub(crate) struct ManagedGateway {
    socket: PathBuf,
    stop: watch::Sender<bool>,
    task: Option<tokio::task::JoinHandle<LaunchResult<()>>>,
}
impl Drop for ManagedGateway {
    fn drop(&mut self) {
        let _ = self.stop.send(true);
        // Prevent new clients even on an error path. Completion is not claimed here;
        // only stop_and_join may certify that every accepted transfer has ended.
        if let Ok(meta) = std::fs::symlink_metadata(&self.socket)
            && meta.file_type().is_socket()
            && meta.uid() != 0
        {
            let _ = std::fs::remove_file(&self.socket);
        }
    }
}

impl ManagedGateway {
    pub(crate) async fn start(
        service: RootService,
        uid: u32,
        handle: SessionHandle,
    ) -> LaunchResult<Self> {
        let binding = service.active_binding(uid, &handle).await?;
        service.gateway_attestor(uid, &handle).await?;
        let config = service.config();
        let request = crate::systemd::request_dir(config, &handle);
        if !request.exists() {
            rootfs::mkdir_root(&request, 0o711)?;
        }
        let request_meta = rootfs::root_dir(&request)?.metadata()?;
        if request_meta.uid() != 0 || request_meta.mode() & 0o022 != 0 {
            return Err(LaunchError::Invalid("root gateway directory required"));
        }
        let socket = request.join("gateway.sock");
        if std::fs::symlink_metadata(&socket).is_ok() {
            return Err(LaunchError::Invalid("existing gateway socket refused"));
        }
        let listener = UnixListener::bind(&socket)?;
        std::fs::set_permissions(&socket, std::fs::Permissions::from_mode(0o600))?;
        std::os::unix::fs::chown(&socket, Some(uid), Some(uid))?;
        let socket_meta = std::fs::symlink_metadata(&socket)?;
        if !socket_meta.file_type().is_socket()
            || socket_meta.uid() != uid
            || socket_meta.mode() & 0o077 != 0
        {
            let _ = std::fs::remove_file(&socket);
            return Err(LaunchError::Invalid("per-session gateway socket ownership"));
        }
        let upstream = config.gateway_socket.clone();
        let (stop, stop_rx) = watch::channel(false);
        let task = tokio::spawn(serve(listener, upstream, service, uid, binding, stop_rx));
        Ok(Self {
            socket,
            stop,
            task: Some(task),
        })
    }

    pub(crate) fn socket(&self) -> &Path {
        &self.socket
    }

    pub(crate) async fn stop_and_join(mut self) -> LaunchResult<()> {
        let _ = self.stop.send(true);
        let task = self.task.take().ok_or(LaunchError::CleanupUncertain)?;
        match timeout(Duration::from_secs(10), task).await {
            Ok(Ok(result)) => result?,
            Ok(Err(_)) | Err(_) => return Err(LaunchError::CleanupUncertain),
        }
        match std::fs::symlink_metadata(&self.socket) {
            Ok(meta) if meta.file_type().is_socket() && meta.uid() != 0 => {
                std::fs::remove_file(&self.socket)?
            }
            Ok(_) => {
                return Err(LaunchError::Invalid(
                    "gateway socket changed during shutdown",
                ));
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
        Ok(())
    }
}

async fn serve(
    listener: UnixListener,
    upstream: PathBuf,
    service: RootService,
    uid: u32,
    binding: LaunchBinding,
    mut stop: watch::Receiver<bool>,
) -> LaunchResult<()> {
    let permits = Arc::new(Semaphore::new(MAX_CONNECTIONS));
    let mut tasks = JoinSet::new();
    loop {
        tokio::select! {
            changed = stop.changed() => { if changed.is_err() || *stop.borrow() { break; } }
            accepted = listener.accept() => {
                let (stream, _) = accepted?;
                if stream.peer_cred()?.uid() != uid { drop(stream); continue; }
                let Ok(permit) = permits.clone().try_acquire_owned() else { drop(stream); continue; };
                let upstream = upstream.clone();
                let service = service.clone();
                let binding = binding.clone();
                tasks.spawn(async move { let _permit = permit; handle_connection(stream, upstream, service, uid, binding).await });
            }
            Some(_result) = tasks.join_next(), if !tasks.is_empty() => {}
        }
    }
    tasks.abort_all();
    while tasks.join_next().await.is_some() {}
    Ok(())
}

async fn handle_connection(
    mut client: UnixStream,
    upstream_path: PathBuf,
    service: RootService,
    uid: u32,
    binding: LaunchBinding,
) -> LaunchResult<()> {
    let result = timeout(CONNECTION_TIMEOUT, async {
        let (method, path, headers, body, mut request_wire) = read_request(&mut client).await?;
        let observation = RootGatewayRequest::from_http(&method, &path, &headers, &body)
            .map_err(|_| LaunchError::Invalid("HTTP request refused"))?;
        let now = rootfs::now()?;
        // Re-authorize the process lease immediately before producing any signed authority.
        if service
            .active_binding(
                uid,
                &SessionHandle {
                    thread: binding.thread,
                    run: binding.run,
                    epoch: binding.epoch,
                },
            )
            .await?
            != binding
        {
            return Err(LaunchError::CleanupUncertain);
        }
        let attestor = service
            .gateway_attestor(
                uid,
                &SessionHandle {
                    thread: binding.thread,
                    run: binding.run,
                    epoch: binding.epoch,
                },
            )
            .await?;
        let receipt = attestor.sign_gateway(observation, now)?;
        append_receipt(&mut request_wire, &receipt)?;
        let mut upstream = UnixStream::connect(upstream_path).await?;
        upstream.write_all(&request_wire).await?;
        upstream.shutdown().await?;
        // This listener admits exactly one fully buffered request. Never relay
        // bytes arriving afterward without a separately signed observation.
        tokio::io::copy(&mut upstream, &mut client).await?;
        Ok::<_, LaunchError>(())
    })
    .await;
    match result {
        Ok(Ok(())) => Ok(()),
        Ok(Err(_)) => {
            let _ = client
                .write_all(
                    b"HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                )
                .await;
            Ok(())
        }
        Err(_) => {
            let _ = client.write_all(b"HTTP/1.1 504 Gateway Timeout\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").await;
            Ok(())
        }
    }
}

async fn read_request(
    client: &mut UnixStream,
) -> LaunchResult<(String, String, Vec<(String, Vec<u8>)>, Vec<u8>, Vec<u8>)> {
    let (head, body_prefix) = timeout(HEADER_TIMEOUT, async {
        let mut bytes = Vec::new();
        let mut chunk = [0u8; 4096];
        loop {
            if let Some(end) = bytes.windows(4).position(|w| w == b"\r\n\r\n") {
                if end > MAX_HEADER_BYTES {
                    return Err(LaunchError::Invalid("HTTP header bound"));
                }
                return Ok::<_, LaunchError>((bytes[..end].to_vec(), bytes[end + 4..].to_vec()));
            }
            if bytes.len() > MAX_HEADER_BYTES {
                return Err(LaunchError::Invalid("HTTP header bound"));
            }
            let count = client.read(&mut chunk).await?;
            if count == 0 {
                return Err(LaunchError::Invalid("truncated HTTP headers"));
            }
            bytes.extend_from_slice(&chunk[..count]);
        }
    })
    .await
    .map_err(|_| LaunchError::Timeout)??;
    let text =
        std::str::from_utf8(&head).map_err(|_| LaunchError::Invalid("HTTP header encoding"))?;
    let mut lines = text.split("\r\n");
    let request_line = lines
        .next()
        .ok_or(LaunchError::Invalid("HTTP request line"))?;
    if request_line.len() > MAX_REQUEST_LINE {
        return Err(LaunchError::Invalid("HTTP request line bound"));
    }
    let mut parts = request_line.split(' ');
    let method = parts.next().unwrap_or_default();
    let path = parts.next().unwrap_or_default();
    if parts.next() != Some("HTTP/1.1")
        || parts.next().is_some()
        || method.is_empty()
        || path.is_empty()
    {
        return Err(LaunchError::Invalid("HTTP/1.1 request required"));
    }
    let mut headers = Vec::new();
    let mut header_wire = Vec::with_capacity(head.len() + 4);
    header_wire.extend_from_slice(head.as_slice());
    header_wire.extend_from_slice(b"\r\n\r\n");
    for line in lines {
        if line.is_empty() {
            continue;
        }
        let (name, value) = line
            .split_once(':')
            .ok_or(LaunchError::Invalid("HTTP field syntax"))?;
        let trimmed = value.trim_matches([' ', '\t']);
        headers.push((name.to_owned(), trimmed.as_bytes().to_vec()));
        if headers.len() > MAX_HEADERS {
            return Err(LaunchError::Invalid("HTTP header count bound"));
        }
    }
    let lengths: Vec<_> = headers
        .iter()
        .filter(|(name, _)| name.eq_ignore_ascii_case("content-length"))
        .collect();
    if lengths.len() > 1 {
        return Err(LaunchError::Invalid("duplicate content length"));
    }
    let length = lengths
        .first()
        .map(|(_, value)| {
            std::str::from_utf8(value)
                .ok()
                .filter(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
                .and_then(|s| s.parse::<usize>().ok())
                .ok_or(LaunchError::Invalid("content length"))
        })
        .transpose()?
        .unwrap_or(0);
    if length > MAX_BODY_BYTES || body_prefix.len() > length {
        return Err(LaunchError::Invalid("HTTP body bound or pipelining"));
    }
    let mut body = body_prefix;
    if body.len() < length {
        let already_read = body.len();
        timeout(HEADER_TIMEOUT, async {
            body.resize(length, 0);
            client
                .read_exact(&mut body[already_read..])
                .await
                .map(|_| ())
        })
        .await
        .map_err(|_| LaunchError::Timeout)??;
    }
    let mut wire = header_wire;
    wire.extend_from_slice(&body);
    Ok((method.to_owned(), path.to_owned(), headers, body, wire))
}

fn append_receipt(wire: &mut Vec<u8>, receipt: &SignedRootReceipt) -> LaunchResult<()> {
    let bytes =
        serde_json::to_vec(receipt).map_err(|_| LaunchError::Invalid("root receipt encoding"))?;
    let header_end = wire
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .ok_or(LaunchError::Invalid("HTTP header terminator"))?;
    if bytes.is_empty()
        || bytes.len() > ROOT_RECEIPT_MAX_BYTES
        || header_end.saturating_add(bytes.len() * 2 + b"x-hearth-root-receipt: \r\n".len())
            > MAX_HEADER_BYTES
    {
        return Err(LaunchError::Invalid("root receipt size"));
    }
    let mut encoded = Vec::with_capacity(bytes.len() * 2);
    for byte in bytes {
        encoded.extend_from_slice(format!("{byte:02x}").as_bytes());
    }
    wire.splice(
        header_end + 2..header_end + 2,
        b"x-hearth-root-receipt: "
            .iter()
            .copied()
            .chain(encoded)
            .chain(b"\r\n".iter().copied()),
    );
    Ok(())
}

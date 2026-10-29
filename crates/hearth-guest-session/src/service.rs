use crate::rootfs;
use crate::*;
use std::os::unix::fs::PermissionsExt;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::net::unix::{OwnedReadHalf, OwnedWriteHalf};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::{Mutex, Semaphore};
use tokio::task::JoinSet;

async fn frame<R: AsyncBufRead + Unpin>(
    reader: &mut R,
    max: usize,
) -> LaunchResult<Option<Vec<u8>>> {
    let mut bytes = Vec::new();
    loop {
        let buffer = reader.fill_buf().await?;
        if buffer.is_empty() {
            if bytes.is_empty() {
                return Ok(None);
            }
            return Err(LaunchError::Invalid("truncated frame"));
        }
        let count = buffer
            .iter()
            .position(|b| *b == b'\n')
            .map(|i| i + 1)
            .unwrap_or(buffer.len());
        if bytes.len() + count > max {
            return Err(LaunchError::Invalid("frame bound"));
        }
        bytes.extend_from_slice(&buffer[..count]);
        reader.consume(count);
        if bytes.last() == Some(&b'\n') {
            return Ok(Some(bytes));
        }
    }
}
async fn forward<R: AsyncBufRead + Unpin, W: AsyncWrite + Unpin>(
    mut reader: R,
    mut writer: W,
) -> LaunchResult<()> {
    while let Some(bytes) = frame(&mut reader, rootfs::MAX_DOCUMENT).await? {
        tokio::time::timeout(Duration::from_secs(5), writer.write_all(&bytes))
            .await
            .map_err(|_| LaunchError::Timeout)??;
    }
    writer.shutdown().await?;
    Ok(())
}
// The connection owner retains this writer through root join. A forwarding task
// returning, panicking or being aborted cannot close the client transport early.
async fn forward_output<R: AsyncBufRead + Unpin>(
    mut reader: R,
    output: Arc<Mutex<OwnedWriteHalf>>,
) -> LaunchResult<()> {
    while let Some(bytes) = frame(&mut reader, rootfs::MAX_DOCUMENT).await? {
        let mut output = output.lock().await;
        tokio::time::timeout(Duration::from_secs(5), output.write_all(&bytes))
            .await
            .map_err(|_| LaunchError::Timeout)??;
    }
    Ok(())
}
async fn completion_response(output: &mut OwnedWriteHalf, report: ExitReport) -> LaunchResult<()> {
    let mut bytes = serde_json::to_vec(&serde_json::json!({"stopped":true,"report":report}))
        .map_err(|_| LaunchError::Invalid("completion encode"))?;
    if bytes.len() > 8192 {
        return Err(LaunchError::Invalid("completion response bound"));
    }
    bytes.push(b'\n');
    tokio::time::timeout(Duration::from_secs(5), output.write_all(&bytes))
        .await
        .map_err(|_| LaunchError::Timeout)??;
    Ok(())
}
async fn signed_response(
    output: &mut OwnedWriteHalf,
    receipt: &SignedRootReceipt,
) -> LaunchResult<()> {
    let mut bytes =
        serde_json::to_vec(receipt).map_err(|_| LaunchError::Invalid("root receipt encode"))?;
    if bytes.len() + 1 > ROOT_RECEIPT_MAX_BYTES {
        return Err(LaunchError::Invalid("root receipt response bound"));
    }
    bytes.push(b'\n');
    tokio::time::timeout(Duration::from_secs(5), output.write_all(&bytes))
        .await
        .map_err(|_| LaunchError::Timeout)??;
    Ok(())
}
async fn launch_connection(
    service: RootService,
    uid: u32,
    input: BufReader<OwnedReadHalf>,
    mut output: OwnedWriteHalf,
    lease: SignedLease,
    launch_document: serde_json::Value,
    challenge: Option<RootChallenge>,
) -> LaunchResult<()> {
    let mut session = service.launch_serviced(uid, lease, launch_document).await?;
    let transport = session
        .take_transport_completion()
        .ok_or(LaunchError::Invalid(
            "service transport completion required",
        ))?;
    let setup = async {
                if let Some(challenge)=challenge {
                    let receipt=service.admission_receipt(uid,&session.ready.handle,challenge).await?;
                    signed_response(&mut output,&receipt).await?;
                } else {
                    let mut accepted=serde_json::to_vec(&serde_json::json!({"accepted":true,"handle":session.ready.handle,"ready":session.ready})).map_err(|_|LaunchError::Invalid("admission response"))?;
                    accepted.push(b'\n');
                    tokio::time::timeout(Duration::from_secs(5),output.write_all(&accepted)).await.map_err(|_|LaunchError::Timeout)??;
                }
                let pipe_in = session
                    .input
                    .take()
                    .ok_or(LaunchError::Invalid("session stdin"))?;
                let pipe_out = session
                    .output
                    .take()
                    .ok_or(LaunchError::Invalid("session stdout"))?;
                Ok::<_, LaunchError>((pipe_in, pipe_out))
            }
            .await;
    let (pipe_in, pipe_out) = match setup {
        Ok(pipes) => pipes,
        Err(error) => {
            let _ = session.shutdown().await;
            let _ = session.join().await;
            return Err(error);
        }
    };
    let retained_output = Arc::new(Mutex::new(output));
    let mut upstream = tokio::spawn(forward(input, pipe_in));
    let mut downstream = tokio::spawn(forward_output(
        BufReader::new(pipe_out),
        retained_output.clone(),
    ));
    let input_finished = tokio::select! {_=&mut upstream=>true,_=&mut downstream=>false};
    let _ = service
        .stop(uid, &session.ready.handle, StopReason::TransportLost)
        .await;
    if input_finished {
        downstream.abort();
        let _ = downstream.await;
    } else {
        upstream.abort();
        let _ = upstream.await;
    }
    let report = session.join().await?;
    if report.status != Status::Stopped
        || !report.cleanup.cgroup_empty
        || !report.cleanup.leader_reaped
        || !report.cleanup.ipc_closed
    {
        return Err(LaunchError::CleanupUncertain);
    }
    let mut retained_output = retained_output.lock().await;
    tokio::time::timeout(Duration::from_secs(5), retained_output.shutdown())
        .await
        .map_err(|_| LaunchError::Timeout)??;
    transport.complete(&report).await?;
    Ok(())
}
async fn connection(service: RootService, socket: UnixStream) -> LaunchResult<()> {
    let uid = socket.peer_cred()?.uid();
    let (input, mut output) = socket.into_split();
    let mut input = BufReader::new(input);
    let bytes = tokio::time::timeout(
        Duration::from_secs(5),
        frame(&mut input, rootfs::MAX_DOCUMENT),
    )
    .await
    .map_err(|_| LaunchError::Timeout)??
    .ok_or(LaunchError::Invalid("service request required"))?;
    let request: ServiceRequest =
        serde_json::from_slice(&bytes).map_err(|_| LaunchError::Invalid("service request"))?;
    match request {
        ServiceRequest::Launch {
            lease,
            launch_document,
        } => launch_connection(service, uid, input, output, lease, launch_document, None).await,
        ServiceRequest::LaunchAuthenticated {
            lease,
            launch_document,
            challenge,
        } => {
            service.validate_root_challenge(&challenge)?;
            launch_connection(
                service,
                uid,
                input,
                output,
                lease,
                launch_document,
                Some(challenge),
            )
            .await
        }
        ServiceRequest::WaitStoppedAuthenticated { handle, challenge } => {
            service.validate_root_challenge(&challenge)?;
            let receipt = service.stopped_receipt(uid, &handle, challenge).await?;
            signed_response(&mut output, &receipt).await
        }
        ServiceRequest::StopAndWaitAuthenticated {
            handle,
            reason,
            challenge,
        } => {
            service.validate_root_challenge(&challenge)?;
            service.stop_and_wait(uid, &handle, reason).await?;
            let receipt = service.stopped_receipt(uid, &handle, challenge).await?;
            signed_response(&mut output, &receipt).await
        }
        ServiceRequest::Renew { handle, lease } => {
            service.renew(uid, &handle, lease).await?;
            output.write_all(b"{\"renewed\":true}\n").await?;
            Ok(())
        }
        ServiceRequest::WaitStopped { handle } => {
            let report = service.wait_stopped(uid, &handle).await?;
            completion_response(&mut output, report).await
        }
        ServiceRequest::StopAndWait { handle, reason } => {
            let report = service.stop_and_wait(uid, &handle, reason).await?;
            completion_response(&mut output, report).await
        }
        ServiceRequest::Stop { handle, reason } => {
            service.stop(uid, &handle, reason).await?;
            output.write_all(b"{\"stopping\":true}\n").await?;
            Ok(())
        }
    }
}
impl RootService {
    /// Root-owned Unix service; native ACP bytes are forwarded only after kernel-peer admission.
    pub async fn serve(self) -> LaunchResult<()> {
        let path = self.config().runtime_root.join("control.sock");
        if path.exists() {
            return Err(LaunchError::Invalid("existing control socket refused"));
        }
        let listener = UnixListener::bind(&path)?;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o666))?;
        let permits = Arc::new(Semaphore::new(16));
        let mut workers = JoinSet::new();
        loop {
            tokio::select! {
                accepted=listener.accept()=>{let (socket,_)=accepted?;let Ok(permit)=permits.clone().try_acquire_owned()else{continue};let service=self.clone();workers.spawn(async move{let _permit=permit;let _=connection(service,socket).await;});},
                _=workers.join_next(),if !workers.is_empty()=>{},
            }
        }
    }
}

//! Own and join every local relay; only challenge-bound root evidence attests remote cleanup.
use super::*;
use crate::native_transport::{VerifiedAdmission, VerifiedCleanup};
use crate::sshexec::RelayDuplex;
use hearth_guest_session::{LaunchBinding, ServiceRequest, SignedLease, StopReason};
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};

const FRAME_LIMIT: usize = hearth_guest_session::ROOT_RECEIPT_MAX_BYTES;
const MANAGEMENT_TIMEOUT: Duration = Duration::from_secs(29);

pub(super) struct RunningTransport {
    pub client: hearth_acp_client::Client,
    pub events: hearth_acp_client::Events,
    connection: hearth_acp_client::Connection,
    relay: RelayDuplex,
    pub admission: VerifiedAdmission,
    drain: tokio::task::JoinHandle<Result<()>>,
}
impl RunningTransport {
    pub async fn launch(
        key: &AgentKey,
        target: &SshTarget,
        trust: &NativeMachineTrust,
        binding: &LaunchBinding,
        lease: SignedLease,
        document: Value,
    ) -> Result<Self> {
        let pending = trust
            .verifier()?
            .challenge(binding.clone(), unix()?)
            .map_err(root_error)?;
        let request = ServiceRequest::LaunchAuthenticated {
            lease,
            launch_document: document,
            challenge: pending.challenge().clone(),
        };
        let mut relay = key.open_guest_relay(target).await?;
        let result = async {
            let mut input = relay
                .take_stdin()
                .ok_or_else(|| Error::Internal("native relay input missing".into()))?;
            let output = relay
                .take_stdout()
                .ok_or_else(|| Error::Internal("native relay output missing".into()))?;
            write_request(&mut input, &request).await?;
            let mut reader = BufReader::new(output);
            let bytes = tokio::time::timeout(Duration::from_secs(25), read_frame(&mut reader))
                .await
                .map_err(|_| Error::Conflict("root admission timed out".into()))??;
            let admission = pending
                .verify_admission(&bytes, unix()?)
                .map_err(root_error)?;
            let (protocol, forward) = tokio::io::duplex(64 * 1024);
            let drain = tokio::spawn(drain_output(reader, forward));
            let (client, events, connection) = hearth_acp_client::Client::connect(
                protocol,
                input,
                hearth_acp_client::Limits::default(),
            );
            Ok((client, events, connection, admission, drain))
        }
        .await;
        match result {
            Ok((client, events, connection, admission, drain)) => Ok(Self {
                client,
                events,
                connection,
                relay,
                admission,
                drain,
            }),
            Err(error) => {
                let _ = relay.shutdown().await;
                Err(error)
            }
        }
    }
    /// This only joins owned local protocol and SSH workers. Root cleanup is separate.
    pub async fn shutdown(self) -> Result<()> {
        let Self {
            client,
            events,
            connection,
            relay,
            mut drain,
            ..
        } = self;
        let requested = client.shutdown().await;
        drop(client);
        drop(events);
        let joined = connection.join().await;
        // RootService owns remote stop on launch input EOF. Keep consuming its
        // output until it joins forwarding, closes IPC and emits raw EOF.
        let drained = match tokio::time::timeout(Duration::from_secs(35), &mut drain).await {
            Ok(Ok(result)) => result,
            Ok(Err(_)) => {
                let _ = relay.shutdown().await;
                return Err(Error::Conflict("native output drain worker failed".into()));
            }
            Err(_) => {
                drain.abort();
                let _ = drain.await;
                let _ = relay.shutdown().await;
                return Err(Error::Conflict("native output drain did not join".into()));
            }
        };
        let relay_exit = relay.wait().await;
        let relay_complete = relay_exit.as_ref().is_ok_and(|exit| {
            exit.status == Some(0)
                && !exit.stop_requested
                && exit.dropped == 0
                && !exit.stderr_incomplete
        });
        if requested.is_err() || joined.is_err() || drained.is_err() || !relay_complete {
            return Err(Error::Conflict(
                "native local protocol shutdown was uncertain".into(),
            ));
        }
        Ok(())
    }
}

pub(super) async fn stop(
    key: &AgentKey,
    target: &SshTarget,
    trust: &NativeMachineTrust,
    binding: &LaunchBinding,
    reason: StopReason,
) -> Result<VerifiedCleanup> {
    let pending = trust
        .verifier()?
        .challenge(binding.clone(), unix()?)
        .map_err(root_error)?;
    let request = ServiceRequest::StopAndWaitAuthenticated {
        handle: binding.handle(),
        reason,
        challenge: pending.challenge().clone(),
    };
    let bytes = management(key, target, &request, MANAGEMENT_TIMEOUT).await?;
    pending.verify_cleanup(&bytes, unix()?).map_err(root_error)
}

pub(super) async fn wait(
    key: &AgentKey,
    target: &SshTarget,
    trust: &NativeMachineTrust,
    binding: &LaunchBinding,
) -> Result<VerifiedCleanup> {
    let pending = trust
        .verifier()?
        .challenge(binding.clone(), unix()?)
        .map_err(root_error)?;
    let request = ServiceRequest::WaitStoppedAuthenticated {
        handle: binding.handle(),
        challenge: pending.challenge().clone(),
    };
    let bytes = management(key, target, &request, MANAGEMENT_TIMEOUT).await?;
    pending.verify_cleanup(&bytes, unix()?).map_err(root_error)
}

pub(super) async fn renew(
    key: &AgentKey,
    target: &SshTarget,
    binding: &LaunchBinding,
    lease: SignedLease,
) -> Result<()> {
    let bytes = management(
        key,
        target,
        &ServiceRequest::Renew {
            handle: binding.handle(),
            lease,
        },
        Duration::from_secs(5),
    )
    .await?;
    // This unauthenticated acknowledgement is transport liveness only. It does
    // not admit execution, advance durable progress, or attest root cleanup.
    let value: Value = serde_json::from_slice(&bytes)?;
    if value != json!({"renewed":true}) {
        return Err(Error::Conflict(
            "root renewal transport did not acknowledge".into(),
        ));
    }
    Ok(())
}
async fn management(
    key: &AgentKey,
    target: &SshTarget,
    request: &ServiceRequest,
    timeout: Duration,
) -> Result<Vec<u8>> {
    let mut relay = key.open_guest_relay(target).await?;
    let result = tokio::time::timeout(timeout, async {
        let mut input = relay
            .take_stdin()
            .ok_or_else(|| Error::Internal("management input missing".into()))?;
        let output = relay
            .take_stdout()
            .ok_or_else(|| Error::Internal("management output missing".into()))?;
        write_request(&mut input, request).await?;
        input.shutdown().await?;
        drop(input);
        let mut output = BufReader::new(output);
        let bytes = read_frame(&mut output).await?;
        let mut extra = [0u8; 1];
        if output.read(&mut extra).await? != 0 {
            return Err(Error::Conflict(
                "root management emitted extra protocol bytes".into(),
            ));
        }
        Ok(bytes)
    })
    .await;
    let joined = relay.shutdown().await;
    match (result, joined) {
        (Ok(Ok(bytes)), Ok(exit)) if exit.dropped == 0 && !exit.stderr_incomplete => Ok(bytes),
        (Ok(Err(error)), _) => Err(error),
        _ => Err(Error::Conflict(
            "root management transport did not complete".into(),
        )),
    }
}
async fn write_request(
    input: &mut (impl tokio::io::AsyncWrite + Unpin),
    request: &ServiceRequest,
) -> Result<()> {
    let mut bytes = serde_json::to_vec(request)?;
    if bytes.len() > 64 * 1024 {
        return Err(Error::Invalid("native root request exceeds limit".into()));
    }
    bytes.push(b'\n');
    tokio::time::timeout(Duration::from_secs(5), async {
        input.write_all(&bytes).await?;
        input.flush().await
    })
    .await
    .map_err(|_| Error::Conflict("native root request write timed out".into()))??;
    Ok(())
}
async fn read_frame(input: &mut (impl AsyncBufRead + Unpin)) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    loop {
        let available = input.fill_buf().await?;
        if available.is_empty() {
            return Err(Error::Conflict("root receipt ended before newline".into()));
        }
        let length = available
            .iter()
            .position(|b| *b == b'\n')
            .map_or(available.len(), |n| n + 1);
        if bytes.len().saturating_add(length) > FRAME_LIMIT {
            return Err(Error::Conflict("root receipt exceeds limit".into()));
        }
        let done = available[length - 1] == b'\n';
        bytes.extend_from_slice(&available[..length]);
        input.consume(length);
        if done {
            bytes.pop();
            return Ok(bytes);
        }
    }
}
fn root_error(error: crate::native_transport::RootTransportError) -> Error {
    Error::Conflict(format!("authenticated root receipt rejected: {error}"))
}
fn unix() -> Result<u64> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|t| t.as_secs())
        .map_err(|_| Error::Internal("native clock predates epoch".into()))
}

async fn drain_output(
    mut source: impl tokio::io::AsyncRead + Unpin,
    mut protocol: tokio::io::DuplexStream,
) -> Result<()> {
    let mut forwarding = true;
    let mut buffer = [0u8; 8192];
    loop {
        let length = source.read(&mut buffer).await?;
        if length == 0 {
            return Ok(());
        }
        if forwarding && protocol.write_all(&buffer[..length]).await.is_err() {
            // ACP has shut down. Still own/drain the raw transport to its EOF.
            forwarding = false;
        }
    }
}

/// Only updates queued before the completed prompt may enter its candidate.
/// No waiting for new callbacks and no unbounded receiver loop is permitted.
pub(super) fn queued_updates(
    events: &mut hearth_acp_client::Events,
) -> Result<Vec<hearth_acp_client::Event>> {
    let mut queued = Vec::new();
    loop {
        match events.try_recv() {
            Ok(event) if queued.len() < 64 => queued.push(event),
            Ok(_) => {
                return Err(Error::Conflict(
                    "native candidate queue exceeds its profile bound".into(),
                ));
            }
            Err(tokio::sync::mpsc::error::TryRecvError::Empty) => return Ok(queued),
            Err(tokio::sync::mpsc::error::TryRecvError::Disconnected) => {
                return Err(Error::Conflict(
                    "native event channel ended at candidate boundary".into(),
                ));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn candidate_drain_preserves_update_queued_before_prompt_reply() {
        let (wire, peer) = tokio::io::duplex(8192);
        let (read, write) = tokio::io::split(wire);
        let server = tokio::spawn(async move {
            let (read, mut write) = tokio::io::split(peer);
            let mut read = BufReader::new(read);
            for (position, result) in [
                json!({"protocolVersion":1,"agentCapabilities":{"loadSession":false},"authMethods":[]}),
                json!({"sessionId":"candidate-fixture"}),
                json!({"stopReason":"end_turn"}),
            ].into_iter().enumerate() {
                let mut request = String::new();
                assert!(read.read_line(&mut request).await.unwrap() > 0);
                let request:Value = serde_json::from_str(&request).unwrap();
                let mut bytes=Vec::new();
                if position==2 {
                    bytes.extend(serde_json::to_vec(&json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"candidate-fixture","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"final observation"}}}})).unwrap());
                    bytes.push(b'\n');
                }
                bytes.extend(serde_json::to_vec(&json!({"jsonrpc":"2.0","id":request["id"],"result":result})).unwrap());
                bytes.push(b'\n');
                write.write_all(&bytes).await.unwrap();
            }
            let mut final_line = String::new();
            assert_eq!(read.read_line(&mut final_line).await.unwrap(), 0);
        });
        let (client, mut events, connection) =
            hearth_acp_client::Client::connect(read, write, hearth_acp_client::Limits::default());
        client.initialize().await.unwrap();
        let session = client.new_session("/home/alice/project").await.unwrap();
        let result = client.prompt(&session, "bounded fixture").await.unwrap();
        let queued = queued_updates(&mut events);
        let second = queued_updates(&mut events);
        // Join all owned work before assertions so the intentional RED mutation
        // cannot leave the protocol peer or client task running.
        let shutdown = client.shutdown().await;
        drop(client);
        drop(events);
        let joined = connection.join().await;
        let server_joined = server.await;
        shutdown.unwrap();
        joined.unwrap();
        server_joined.unwrap();
        assert_eq!(result.stop_reason, "end_turn");
        let queued = queued.unwrap();
        assert_eq!(
            queued.len(),
            1,
            "the preceding queued update must survive the prompt reply"
        );
        assert!(
            matches!(&queued[0],hearth_acp_client::Event::Update { update,.. } if update["content"]["text"]=="final observation")
        );
        assert!(
            second.unwrap().is_empty(),
            "candidate observations are consumed once"
        );
    }
}

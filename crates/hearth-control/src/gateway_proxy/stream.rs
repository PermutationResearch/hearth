use super::*;
use crate::Error;
use crate::gateway_accounting::{AccountingScope, CallOutcome, Reservation};
use crate::gateway_meter::{Protocol, SseUsageObserver, decode_json};
use crate::models::Model;
use tokio::time::{Instant, Interval};

pub(super) struct Control {
    pub cancel: watch::Receiver<bool>,
    pub global: watch::Receiver<bool>,
}
pub(super) async fn stopped(receiver: &mut watch::Receiver<bool>) {
    loop {
        if *receiver.borrow_and_update() {
            return;
        }
        if receiver.changed().await.is_err() {
            return;
        }
    }
}
impl Control {
    pub async fn stage<T>(
        &mut self,
        future: impl std::future::Future<Output = T>,
    ) -> std::result::Result<T, GatewayCallEnd> {
        tokio::select! {
            biased;
            _=stopped(&mut self.cancel)=>Err(GatewayCallEnd::Cancelled),
            _=stopped(&mut self.global)=>Err(GatewayCallEnd::Cancelled),
            result=tokio::time::timeout(OP_TIMEOUT,future)=>result.map_err(|_|GatewayCallEnd::AccountingError),
        }
    }
}
pub(super) struct Guard {
    pub control: Control,
    pub scope: AccountingScope,
    pub accounting: GatewayAccounting,
    pub reservation: Option<Reservation>,
    pub idle: Duration,
    deadline: Instant,
    poll: Interval,
}
impl Guard {
    pub fn new(
        control: Control,
        scope: AccountingScope,
        accounting: GatewayAccounting,
        reservation: Option<Reservation>,
        limits: &GatewayLimits,
    ) -> Self {
        let mut poll = tokio::time::interval(limits.authority_poll);
        poll.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        Self {
            control,
            scope,
            accounting,
            reservation,
            idle: limits.idle_timeout,
            deadline: Instant::now() + limits.idle_timeout,
            poll,
        }
    }
    pub async fn race<T>(
        &mut self,
        future: impl std::future::Future<Output = T>,
    ) -> std::result::Result<T, GatewayCallEnd> {
        tokio::pin!(future);
        loop {
            tokio::select! {
                biased;
                _=stopped(&mut self.control.cancel)=>return Err(GatewayCallEnd::Cancelled),
                _=stopped(&mut self.control.global)=>return Err(GatewayCallEnd::Cancelled),
                _=tokio::time::sleep_until(self.deadline)=>return Err(GatewayCallEnd::Idle),
                _=self.poll.tick()=>{
                    match tokio::time::timeout(OP_TIMEOUT,self.accounting.revalidate_scope(&self.scope)).await {
                        Ok(Ok(()))=>{},
                        Ok(Err(Error::Internal(_)))|Err(_)=>return Err(GatewayCallEnd::AccountingError),
                        _=>return Err(GatewayCallEnd::Revoked),
                    }
                },
                value=&mut future=>return Ok(value),
            }
        }
    }
    pub async fn activity(&mut self) -> std::result::Result<(), GatewayCallEnd> {
        if let Some(reservation) = &self.reservation {
            match tokio::time::timeout(OP_TIMEOUT, self.accounting.touch(reservation, &self.scope))
                .await
            {
                Ok(Ok(())) => {}
                Ok(Err(Error::Internal(_))) | Err(_) => {
                    return Err(GatewayCallEnd::AccountingError);
                }
                _ => return Err(GatewayCallEnd::Revoked),
            }
        }
        self.deadline = Instant::now() + self.idle;
        Ok(())
    }
}

enum Item {
    Bytes(Bytes),
    End,
    Error,
}
struct BodyState {
    receiver: mpsc::Receiver<Item>,
    _cancel: CancelOnDrop,
    ended: bool,
}
fn body(receiver: mpsc::Receiver<Item>, cancel: watch::Sender<bool>) -> Body {
    let state = BodyState {
        receiver,
        _cancel: CancelOnDrop(Some(cancel)),
        ended: false,
    };
    Body::from_stream(futures_util::stream::unfold(
        state,
        |mut state| async move {
            if state.ended {
                return None;
            }
            match state.receiver.recv().await {
                Some(Item::Bytes(bytes)) => Some((Ok::<_, std::io::Error>(bytes), state)),
                Some(Item::End) => None,
                Some(Item::Error) | None => {
                    state.ended = true;
                    Some((
                        Err(std::io::Error::other(
                            "gateway stream did not finish cleanly",
                        )),
                        state,
                    ))
                }
            }
        },
    ))
}
/// The worker owns upstream Response until it is explicitly dropped, then
/// settles before publishing clean EOF. No SDK client or second ledger runs.
pub(super) async fn forward(
    mut upstream: reqwest::Response,
    respond: oneshot::Sender<Response<Body>>,
    cancel: watch::Sender<bool>,
    mut guard: Guard,
    model: Arc<Model>,
    request: Uuid,
) -> Option<GatewayCallReceipt> {
    let status = upstream.status();
    let sse = upstream
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.to_ascii_lowercase().starts_with("text/event-stream"));
    let protocol = if model.config.kind == crate::models::ModelKind::Anthropic {
        Protocol::Anthropic
    } else {
        Protocol::Responses
    };
    let mut meter = SseUsageObserver::new(protocol);
    let mut json = Vec::new();
    let mut json_complete = true;
    let (output, input) = mpsc::channel(2);
    let mut response = Response::new(body(input, cancel));
    *response.status_mut() = status;
    *response.headers_mut() = request::end_to_end(upstream.headers(), false);
    let delivered = respond.send(response).is_ok();
    let mut end = if status.is_success() {
        GatewayCallEnd::Completed
    } else {
        GatewayCallEnd::UpstreamError
    };
    let mut eof = false;
    let mut metadata_bytes = 0_usize;
    if !delivered {
        end = GatewayCallEnd::Cancelled;
    } else if let Err(reason) = guard.activity().await {
        end = reason;
    } else {
        'read: loop {
            let chunk = match guard.race(upstream.chunk()).await {
                Ok(Ok(Some(chunk))) => chunk,
                Ok(Ok(None)) => {
                    eof = true;
                    break;
                }
                Ok(Err(_)) => {
                    end = GatewayCallEnd::UpstreamError;
                    break;
                }
                Err(reason) => {
                    end = reason;
                    break;
                }
            };
            if chunk.is_empty() {
                continue;
            }
            if guard.reservation.is_none() {
                metadata_bytes = metadata_bytes.saturating_add(chunk.len());
                if metadata_bytes > 64 * 1024 {
                    end = GatewayCallEnd::UpstreamError;
                    break;
                }
            }
            if let Err(reason) = guard.activity().await {
                end = reason;
                break;
            }
            if sse {
                meter.push(&chunk);
            } else if json_complete {
                if json.len().saturating_add(chunk.len()) <= 64 * 1024 {
                    json.extend_from_slice(&chunk);
                } else {
                    json_complete = false;
                    json.clear();
                }
            }
            for part in chunk.chunks(16 * 1024) {
                match guard
                    .race(output.send(Item::Bytes(Bytes::copy_from_slice(part))))
                    .await
                {
                    Ok(Ok(())) => {}
                    Ok(Err(_)) => {
                        end = GatewayCallEnd::Cancelled;
                        break 'read;
                    }
                    Err(reason) => {
                        end = reason;
                        break 'read;
                    }
                }
            }
        }
    }
    // Closing this object closes the actual remote stream before settlement/join.
    drop(upstream);
    let natural = eof
        && matches!(
            end,
            GatewayCallEnd::Completed | GatewayCallEnd::UpstreamError
        );
    let reported = if natural {
        if sse {
            meter.finish()
        } else if json_complete {
            decode_json(protocol, &json)
        } else {
            None
        }
    } else {
        None
    };
    let usage = pricing::measured(&model, reported);
    let receipt = finalize(&guard, request, end, usage).await;
    let clean = natural
        && receipt
            .as_ref()
            .is_none_or(|receipt| !receipt.accounting_error);
    // Output backpressure remains cancellable after accounting has committed.
    // A failed worker/settlement never looks like clean HTTP body EOF.
    let final_item = if clean { Item::End } else { Item::Error };
    let _ = tokio::select! {
        biased;
        _=stopped(&mut guard.control.cancel)=>false,
        _=stopped(&mut guard.control.global)=>false,
        result=tokio::time::timeout(guard.idle,output.send(final_item))=>matches!(result,Ok(Ok(()))),
    };
    receipt
}

pub(super) async fn finalize(
    guard: &Guard,
    request: Uuid,
    end: GatewayCallEnd,
    usage: Option<crate::models::Usage>,
) -> Option<GatewayCallReceipt> {
    let reservation = guard.reservation.as_ref()?;
    let outcome = match end {
        GatewayCallEnd::Completed => CallOutcome::Ok,
        GatewayCallEnd::Cancelled | GatewayCallEnd::Revoked | GatewayCallEnd::Idle => {
            CallOutcome::Cancelled
        }
        _ => CallOutcome::Error,
    };
    let result = if end == GatewayCallEnd::Idle {
        match recover_all(&guard.accounting).await {
            Ok(_) => tokio::time::timeout(OP_TIMEOUT, guard.accounting.finalization(reservation))
                .await
                .ok()
                .and_then(std::result::Result::ok)
                .flatten(),
            Err(_) => None,
        }
    } else {
        match tokio::time::timeout(
            OP_TIMEOUT,
            guard.accounting.settle(reservation, outcome, usage),
        )
        .await
        {
            Ok(Ok(result)) => Some(result),
            // The periodic recovery owner may already have classified an idle
            // attempt. Only its actual durable result can serve as evidence.
            _ => tokio::time::timeout(OP_TIMEOUT, guard.accounting.finalization(reservation))
                .await
                .ok()
                .and_then(std::result::Result::ok)
                .flatten()
                .filter(|result| {
                    result.kind == crate::gateway_accounting::FinalizationKind::Abandoned
                }),
        }
    };
    let failed = result.is_none();
    Some(GatewayCallReceipt {
        request,
        end: if failed {
            GatewayCallEnd::AccountingError
        } else {
            end
        },
        finalization: result,
        accounting_error: failed,
    })
}

//! Component gateway whose accepting transport supplies immutable machine identity.
//! Production machine-bound bridge wiring is a separate qualification gate.
use crate::gateway_accounting::{Finalization, GatewayAccounting};
use crate::gateway_grants::GatewayGrants;
use crate::models::Models;
use crate::{Error, Result};
use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::State;
use axum::http::{HeaderMap, Request, Response, StatusCode};
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{Mutex, mpsc, oneshot, watch};
use tokio::task::{JoinHandle, JoinSet};
use uuid::Uuid;

mod encoding;
pub(crate) mod pricing;
mod request;
mod stream;
const OP_TIMEOUT: Duration = Duration::from_secs(5);
const RECEIPTS: usize = 64;

#[derive(Clone, Debug)]
pub struct GatewayLimits {
    pub messages_body_bytes: usize,
    pub responses_body_bytes: usize,
    pub decoded_body_bytes: usize,
    pub zstd_window_bytes: usize,
    pub idle_timeout: Duration,
    pub authority_poll: Duration,
    pub max_inflight: usize,
}
impl Default for GatewayLimits {
    fn default() -> Self {
        Self {
            messages_body_bytes: 4 * 1024 * 1024,
            responses_body_bytes: 8 * 1024 * 1024,
            decoded_body_bytes: 2 * 1024 * 1024,
            zstd_window_bytes: 2 * 1024 * 1024,
            idle_timeout: Duration::from_secs(30),
            authority_poll: Duration::from_secs(1),
            max_inflight: 32,
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GatewayCallEnd {
    Completed,
    Cancelled,
    Revoked,
    Idle,
    UpstreamError,
    AccountingError,
}
#[derive(Clone, Debug)]
pub struct GatewayCallReceipt {
    pub request: Uuid,
    pub end: GatewayCallEnd,
    pub finalization: Option<Finalization>,
    pub accounting_error: bool,
}
/// Receipt history is bounded; aggregate counters retain omitted failures.
#[derive(Clone, Debug, Default)]
pub struct GatewayShutdownReport {
    pub completed: usize,
    pub accounting_failures: usize,
    pub dropped_receipts: usize,
    pub receipts: Vec<GatewayCallReceipt>,
    pub recovered: u64,
    pub recovery_failures: usize,
    pub worker_failures: usize,
}
#[derive(Clone)]
pub struct GatewayProxy {
    inner: Arc<Inner>,
}
struct Inner {
    commands: mpsc::Sender<Command>,
    stop: watch::Sender<bool>,
    completion: Completion,
}
impl Drop for Inner {
    fn drop(&mut self) {
        let _ = self.stop.send(true);
    }
}
#[derive(Clone)]
struct Context {
    machine: Uuid,
    grants: GatewayGrants,
    accounting: GatewayAccounting,
    routes: Arc<BTreeMap<String, Arc<request::Route>>>,
    client: reqwest::Client,
    limits: GatewayLimits,
}
struct Command {
    request: Request<Body>,
    respond: oneshot::Sender<Response<Body>>,
    cancel: watch::Sender<bool>,
    control: stream::Control,
}
struct CancelOnDrop(Option<watch::Sender<bool>>);
impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        if let Some(stop) = self.0.take() {
            let _ = stop.send(true);
        }
    }
}
#[derive(Clone)]
struct Completion {
    task: Arc<Mutex<Option<JoinHandle<()>>>>,
    result: watch::Receiver<Option<GatewayShutdownReport>>,
}
impl Completion {
    async fn wait(&self) -> Result<GatewayShutdownReport> {
        let mut task = self.task.lock().await;
        if let Some(handle) = task.as_mut() {
            let joined = handle.await;
            *task = None;
            joined.map_err(|_| Error::Internal("gateway manager did not join cleanly".into()))?;
        }
        self.result
            .borrow()
            .clone()
            .ok_or_else(|| Error::Internal("gateway completion receipt is unavailable".into()))
    }
}
impl GatewayProxy {
    /// Only the accepting trusted transport may choose `machine`. There is no
    /// header/body parameter that can override this binding.
    pub fn for_machine(
        machine: Uuid,
        grants: GatewayGrants,
        accounting: GatewayAccounting,
        models: Models,
        limits: GatewayLimits,
    ) -> Result<Self> {
        if !(1..=128).contains(&limits.max_inflight)
            || [limits.messages_body_bytes, limits.responses_body_bytes]
                .iter()
                .any(|n| *n == 0 || *n > 8 * 1024 * 1024)
            || limits.decoded_body_bytes == 0
            || limits.decoded_body_bytes > 2 * 1024 * 1024
            || limits.zstd_window_bytes == 0
            || limits.zstd_window_bytes > limits.decoded_body_bytes
            || limits.idle_timeout.subsec_nanos() != 0
            || !(1..=300).contains(&limits.idle_timeout.as_secs())
            || limits.authority_poll < Duration::from_millis(1)
            || limits.authority_poll > Duration::from_secs(1)
        {
            return Err(Error::Invalid("invalid bounded gateway limits".into()));
        }
        tokio::runtime::Handle::try_current()
            .map_err(|_| Error::Invalid("gateway requires an owned Tokio runtime".into()))?;
        let mut routes = BTreeMap::new();
        for name in models.names() {
            let model = models.get(&name).expect("a named configured model exists");
            routes.insert(name, Arc::new(request::Route::new(model)?));
        }
        crate::tls::install_provider();
        let client = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .connect_timeout(Duration::from_secs(10))
            .pool_max_idle_per_host(0)
            .build()
            .map_err(|_| {
                Error::Invalid("gateway upstream client could not be initialized".into())
            })?;
        let (commands, receiver) = mpsc::channel(limits.max_inflight);
        let (stop, stopped) = watch::channel(false);
        let (finished, result) = watch::channel(None);
        let context = Context {
            machine,
            grants,
            accounting,
            routes: Arc::new(routes),
            client,
            limits,
        };
        let manager_stop = stop.clone();
        let task = tokio::spawn(async move {
            let report = manager(context, receiver, stopped, manager_stop).await;
            let _ = finished.send(Some(report));
        });
        Ok(Self {
            inner: Arc::new(Inner {
                commands,
                stop,
                completion: Completion {
                    task: Arc::new(Mutex::new(Some(task))),
                    result,
                },
            }),
        })
    }
    pub(crate) fn request_shutdown(&self) {
        let _ = self.inner.stop.send(true);
    }
    pub(crate) async fn forward(&self, request: Request<Body>) -> Response<Body> {
        dispatch(State(self.clone()), request).await
    }
    pub fn router(&self) -> Router {
        Router::new().fallback(dispatch).with_state(self.clone())
    }
    /// Stop admission, cancel upstream work and join every worker/settlement.
    /// Successful body EOF alone is never this completion receipt.
    pub async fn shutdown(&self) -> Result<GatewayShutdownReport> {
        let _ = self.inner.stop.send(true);
        self.inner.completion.wait().await
    }
}

async fn dispatch(State(proxy): State<GatewayProxy>, request: Request<Body>) -> Response<Body> {
    if *proxy.inner.stop.borrow() {
        return request::failure(StatusCode::SERVICE_UNAVAILABLE, false);
    }
    let (respond, response) = oneshot::channel();
    let (cancel, cancelled) = watch::channel(false);
    let mut ownership = CancelOnDrop(Some(cancel.clone()));
    let command = Command {
        request,
        respond,
        cancel,
        control: stream::Control {
            cancel: cancelled,
            global: proxy.inner.stop.subscribe(),
        },
    };
    if proxy.inner.commands.try_send(command).is_err() {
        return request::failure(StatusCode::SERVICE_UNAVAILABLE, false);
    }
    match response.await {
        Ok(response) => {
            ownership.0 = None;
            response
        }
        Err(_) => request::failure(StatusCode::SERVICE_UNAVAILABLE, false),
    }
}

/// Recovery is bounded in time and pages, but success requires observing zero.
/// Errors stop admission rather than silently leaving an unobserved orphan.
async fn recover_all(accounting: &GatewayAccounting) -> Result<u64> {
    tokio::time::timeout(OP_TIMEOUT, async {
        accounting.require_owner().await?;
        let mut recovered = 0_u64;
        for _ in 0..32 {
            let count = accounting.recover().await?;
            recovered = recovered.saturating_add(count);
            if count == 0 {
                return Ok(recovered);
            }
        }
        Err(Error::Internal(
            "gateway recovery has more bounded pages to classify".into(),
        ))
    })
    .await
    .map_err(|_| Error::Internal("gateway recovery timed out".into()))?
}
fn retain(report: &mut GatewayShutdownReport, receipt: GatewayCallReceipt) {
    report.completed = report.completed.saturating_add(1);
    if receipt.accounting_error {
        report.accounting_failures = report.accounting_failures.saturating_add(1);
    }
    if report.receipts.len() == RECEIPTS {
        report.receipts.remove(0);
        report.dropped_receipts = report.dropped_receipts.saturating_add(1);
    }
    report.receipts.push(receipt);
}
async fn manager(
    context: Context,
    mut commands: mpsc::Receiver<Command>,
    mut stop: watch::Receiver<bool>,
    stop_all: watch::Sender<bool>,
) -> GatewayShutdownReport {
    let mut report = GatewayShutdownReport::default();
    match recover_all(&context.accounting).await {
        Ok(count) => report.recovered = count,
        Err(_) => {
            report.recovery_failures += 1;
            report.accounting_failures += 1;
            let _ = stop_all.send(true);
        }
    }
    let mut tasks = JoinSet::new();
    let mut recovery = tokio::time::interval(Duration::from_secs(1));
    recovery.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    recovery.tick().await;
    let mut closing = false;
    loop {
        if *stop.borrow() && !closing {
            closing = true;
            commands.close();
            while let Ok(command) = commands.try_recv() {
                let _ = command
                    .respond
                    .send(request::failure(StatusCode::SERVICE_UNAVAILABLE, false));
            }
        }
        if closing && tasks.is_empty() {
            break;
        }
        tokio::select! {
            biased;
            _=stream::stopped(&mut stop),if !closing=>{},
            joined=tasks.join_next(),if !tasks.is_empty()=>match joined {
                Some(Ok(Some(receipt)))=>retain(&mut report,receipt),
                Some(Err(_))=>{report.worker_failures+=1;report.accounting_failures+=1;let _=stop_all.send(true);},_=>{},
            },
            _=recovery.tick(),if !closing=>match recover_all(&context.accounting).await {
                Ok(count)=>report.recovered=report.recovered.saturating_add(count),
                Err(_)=>{report.recovery_failures+=1;report.accounting_failures+=1;let _=stop_all.send(true);},
            },
            command=commands.recv(),if !closing&&tasks.len()<context.limits.max_inflight=>{
                if let Some(command)=command {tasks.spawn(request::run(context.clone(),command,stop.clone()));}
                else {let _=stop_all.send(true);}
            },
        }
    }
    report
}

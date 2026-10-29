//! Explicit session ingress: root evidence, durable replay fence, JWT scope, then accounting.
use crate::db::GenericClient;
use crate::gateway_accounting::GatewayAccounting;
use crate::gateway_grants::{GatewayGrants, IssuedGrant};
use crate::gateway_proxy::{GatewayLimits, GatewayProxy};
use crate::models::Models;
use crate::threads::{
    NativeGatewayFactory, NativeGatewaySession, NativeMachineTrust, SessionLease,
    validate_gateway_scope,
};
use crate::{Error, Result};
use axum::Router;
use axum::body::Body;
use axum::extract::State;
use axum::http::{Request, Response, StatusCode};
use hearth_guest_session::{
    LaunchBinding, ROOT_RECEIPT_MAX_BYTES, RootGatewayRequest, SignedRootReceipt,
};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use uuid::Uuid;

pub const ROOT_RECEIPT_HEADER: &str = "x-hearth-root-receipt";
const MAX_BODY: usize = 8 * 1024 * 1024;
const DEADLINE: Duration = Duration::from_secs(5);
#[derive(Clone)]
pub struct NativeGateway {
    inner: Arc<Inner>,
}
struct Inner {
    pool: deadpool_postgres::Pool,
    grants: GatewayGrants,
    accounting: GatewayAccounting,
    models: Models,
    limits: GatewayLimits,
    sessions: Mutex<BTreeMap<Uuid, Arc<Registration>>>,
}
struct Registration {
    lease: SessionLease,
    binding: LaunchBinding,
    trust: NativeMachineTrust,
    proxy: GatewayProxy,
    closed: AtomicBool,
}
struct Session {
    gateway: NativeGateway,
    registration: Arc<Registration>,
    grant: IssuedGrant,
}
impl NativeGateway {
    pub fn new(
        pool: deadpool_postgres::Pool,
        grants: GatewayGrants,
        accounting: GatewayAccounting,
        models: Models,
        limits: GatewayLimits,
    ) -> Result<Self> {
        Ok(Self {
            inner: Arc::new(Inner {
                pool,
                grants,
                accounting,
                models,
                limits,
                sessions: Mutex::new(BTreeMap::new()),
            }),
        })
    }
    /// Mount only at the operator's machine transport ingress. Request fields
    /// cannot enroll a key, install a session, or change the upstream model route.
    pub fn router(&self) -> Router {
        Router::new().fallback(dispatch).with_state(self.clone())
    }
    fn retire(&self, registration: &Arc<Registration>) {
        registration.closed.store(true, Ordering::Release);
        if let Ok(mut sessions) = self.inner.sessions.lock() {
            let run = registration.lease.scope().run;
            if sessions
                .get(&run)
                .is_some_and(|entry| Arc::ptr_eq(entry, registration))
            {
                sessions.remove(&run);
            }
        }
        registration.proxy.request_shutdown();
    }
    async fn admit(
        &self,
        lease: &SessionLease,
        binding: &LaunchBinding,
        trust: &NativeMachineTrust,
    ) -> Result<Box<dyn NativeGatewaySession>> {
        validate_gateway_scope(lease.scope(), binding, trust)?;
        {
            let sessions = self
                .inner
                .sessions
                .lock()
                .map_err(|_| Error::Internal("native ingress registry unavailable".into()))?;
            if sessions.len() >= 1024 || sessions.contains_key(&lease.scope().run) {
                return Err(Error::Conflict(
                    "native ingress already admitted or at capacity".into(),
                ));
            }
        }
        let row = self.inner.pool.get().await?.query_opt("SELECT guest_binding,machine_boot_id,root_key_sha256 FROM provider_runtime_launches WHERE session_id=$1", &[&lease.scope().session]).await?.ok_or_else(|| Error::Conflict("native ingress requires a previously pinned launch".into()))?;
        if row.get::<_, serde_json::Value>(0) != serde_json::to_value(binding)?
            || row.get::<_, Uuid>(1) != trust.boot()
            || row.get::<_, String>(2) != trust.key_sha256()
        {
            return Err(Error::Denied(
                "native ingress enrollment differs from the pinned launch".into(),
            ));
        }
        let grant = self.inner.grants.mint(lease).await?;
        let proxy = match GatewayProxy::for_machine(
            trust.machine(),
            self.inner.grants.clone(),
            self.inner.accounting.clone(),
            self.inner.models.clone(),
            self.inner.limits.clone(),
        ) {
            Ok(proxy) => proxy,
            Err(error) => {
                self.inner
                    .grants
                    .revoke(grant.jti(), "native ingress construction failed")
                    .await?;
                return Err(error);
            }
        };
        let registration = Arc::new(Registration {
            lease: lease.clone(),
            binding: binding.clone(),
            trust: trust.clone(),
            proxy,
            closed: AtomicBool::new(false),
        });
        let installed = {
            let mut sessions = self
                .inner
                .sessions
                .lock()
                .map_err(|_| Error::Internal("native ingress registry unavailable".into()))?;
            if sessions.len() >= 1024 || sessions.contains_key(&lease.scope().run) {
                false
            } else {
                sessions.insert(lease.scope().run, registration.clone());
                true
            }
        };
        let session = Session {
            gateway: self.clone(),
            registration,
            grant,
        };
        if !installed {
            Box::new(session).shutdown().await?;
            return Err(Error::Conflict(
                "native ingress admission raced another session".into(),
            ));
        }
        Ok(Box::new(session))
    }
}
#[async_trait::async_trait]
impl NativeGatewayFactory for NativeGateway {
    async fn open(
        &self,
        lease: &SessionLease,
        binding: &LaunchBinding,
        trust: &NativeMachineTrust,
    ) -> Result<Box<dyn NativeGatewaySession>> {
        tokio::time::timeout(DEADLINE, self.admit(lease, binding, trust))
            .await
            .map_err(|_| {
                Error::Conflict("native ingress admission timed out; reconcile its grant".into())
            })?
    }
}
impl Drop for Session {
    fn drop(&mut self) {
        // Lost callers stop admission but receive no cleanup/settlement evidence.
        self.gateway.retire(&self.registration);
    }
}
#[async_trait::async_trait]
impl NativeGatewaySession for Session {
    fn token(&self) -> &str {
        self.grant.token()
    }
    fn expires_at_unix(&self) -> i64 {
        self.grant.expires_at_unix()
    }
    async fn shutdown(self: Box<Self>) -> Result<()> {
        self.gateway.retire(&self.registration);
        let revoked = self
            .gateway
            .inner
            .grants
            .revoke(self.grant.jti(), "native session ingress closed")
            .await;
        let joined = self.registration.proxy.shutdown().await;
        revoked?;
        let report = joined?;
        if report.accounting_failures != 0
            || report.recovery_failures != 0
            || report.worker_failures != 0
        {
            return Err(Error::Conflict(
                "native gateway settlement or worker completion is uncertain".into(),
            ));
        }
        Ok(())
    }
}
fn refusal(status: StatusCode) -> Response<Body> {
    Response::builder()
        .status(status)
        .header("content-type", "application/json")
        .body(Body::from("{\"error\":\"native gateway request refused\"}"))
        .expect("fixed response")
}
fn decode_proof(value: &[u8]) -> Option<Vec<u8>> {
    if value.is_empty()
        || value.len() > ROOT_RECEIPT_MAX_BYTES * 2
        || !value.len().is_multiple_of(2)
    {
        return None;
    }
    fn nibble(b: u8) -> Option<u8> {
        match b {
            b'0'..=b'9' => Some(b - b'0'),
            b'a'..=b'f' => Some(b - b'a' + 10),
            _ => None,
        }
    }
    value
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| Some(nibble(pair[0])? * 16 + nibble(pair[1])?))
        .collect()
}
fn token(headers: &axum::http::HeaderMap, provider: &str) -> Option<String> {
    let auth = headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "));
    let api = headers.get("x-api-key").and_then(|v| v.to_str().ok());
    if auth.zip(api).is_some_and(|(a, b)| a != b) {
        return None;
    }
    let token = if provider == "claude_agent" {
        api.or(auth)
    } else {
        auth
    }?;
    if token.is_empty() || token.len() > 16384 {
        None
    } else {
        Some(token.to_owned())
    }
}
async fn dispatch(State(gateway): State<NativeGateway>, request: Request<Body>) -> Response<Body> {
    match tokio::time::timeout(DEADLINE, inspect(&gateway, request)).await {
        Ok(Ok((registration, request))) => registration.proxy.forward(request).await,
        Ok(Err(status)) => refusal(status),
        Err(_) => refusal(StatusCode::REQUEST_TIMEOUT),
    }
}
async fn inspect(
    gateway: &NativeGateway,
    request: Request<Body>,
) -> std::result::Result<(Arc<Registration>, Request<Body>), StatusCode> {
    let (mut parts, body) = request.into_parts();
    if parts.headers.get_all(ROOT_RECEIPT_HEADER).iter().count() != 1 {
        return Err(StatusCode::UNAUTHORIZED);
    }
    let bytes = decode_proof(
        parts
            .headers
            .get(ROOT_RECEIPT_HEADER)
            .ok_or(StatusCode::UNAUTHORIZED)?
            .as_bytes(),
    )
    .ok_or(StatusCode::UNAUTHORIZED)?;
    let signed = SignedRootReceipt::from_json(&bytes).map_err(|_| StatusCode::UNAUTHORIZED)?;
    let registration = {
        gateway
            .inner
            .sessions
            .lock()
            .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?
            .get(&signed.claims.binding.run)
            .cloned()
    }
    .ok_or(StatusCode::UNAUTHORIZED)?;
    if registration.closed.load(Ordering::Acquire) {
        return Err(StatusCode::UNAUTHORIZED);
    }
    parts.headers.remove(ROOT_RECEIPT_HEADER);
    let headers = parts
        .headers
        .iter()
        .map(|(name, value)| (name.as_str().to_owned(), value.as_bytes().to_vec()))
        .collect::<Vec<_>>();
    if headers
        .iter()
        .map(|(n, v)| n.len() + v.len())
        .sum::<usize>()
        > 65536
    {
        return Err(StatusCode::REQUEST_HEADER_FIELDS_TOO_LARGE);
    }
    let raw = axum::body::to_bytes(body, MAX_BODY)
        .await
        .map_err(|_| StatusCode::PAYLOAD_TOO_LARGE)?;
    let path = parts
        .uri
        .path_and_query()
        .ok_or(StatusCode::UNAUTHORIZED)?
        .as_str();
    let observed = RootGatewayRequest::from_http(parts.method.as_str(), path, &headers, &raw)
        .map_err(|_| StatusCode::UNAUTHORIZED)?;
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?
        .as_secs();
    let verified = registration
        .trust
        .verifier()
        .map_err(|_| StatusCode::UNAUTHORIZED)?
        .verify_gateway_request(&bytes, &registration.binding, &observed, now)
        .map_err(|_| StatusCode::UNAUTHORIZED)?;
    let bearer = token(&parts.headers, &registration.lease.scope().provider)
        .ok_or(StatusCode::UNAUTHORIZED)?;
    let scope = gateway
        .inner
        .grants
        .verify(&bearer, registration.trust.machine())
        .await
        .map_err(|_| StatusCode::UNAUTHORIZED)?;
    if scope.scope() != registration.lease.scope() || registration.closed.load(Ordering::Acquire) {
        return Err(StatusCode::UNAUTHORIZED);
    }
    let s = registration.lease.scope();
    let boot = registration.trust.boot();
    let nonce = &verified.challenge().nonce;
    let expiry =
        i64::try_from(verified.challenge().expires_at).map_err(|_| StatusCode::UNAUTHORIZED)?;
    let fingerprint = registration.trust.key_sha256();
    let binding =
        serde_json::to_value(&registration.binding).map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
    let digest = format!("{:x}", Sha256::digest(&bytes));
    let accepted=gateway.inner.pool.get().await.map_err(|_|StatusCode::SERVICE_UNAVAILABLE)?.execute("INSERT INTO native_gateway_root_nonces(machine_id,machine_boot_id,nonce,session_id,request_digest,expires_at) SELECT $1,$2,$3,$4,$5,to_timestamp($6::bigint) FROM provider_runtime_sessions s JOIN provider_runtime_launches l ON l.session_id=s.id WHERE s.id=$4 AND s.state='active' AND s.expires_at>clock_timestamp() AND l.guest_binding=$7 AND l.machine_boot_id=$2 AND l.root_key_sha256=$8 ON CONFLICT DO NOTHING",&[&s.machine,&boot,&nonce,&s.session,&digest,&expiry,&binding,&fingerprint]).await.map_err(|_|StatusCode::SERVICE_UNAVAILABLE)?;
    if accepted != 1 {
        return Err(StatusCode::CONFLICT);
    }
    Ok((registration, Request::from_parts(parts, Body::from(raw))))
}

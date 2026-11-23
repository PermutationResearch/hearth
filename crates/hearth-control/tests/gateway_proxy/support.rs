use super::common;
pub(super) use common::{TempDir, TestDb};
pub(super) use hearth_control::threads::ProviderSessions;
pub(super) use hearth_control::{
    gateway_accounting::GatewayAccounting,
    gateway_grants::GatewayGrants,
    gateway_proxy::{GatewayCallEnd, GatewayLimits, GatewayProxy},
    models::{ModelConfig, ModelKind, Models},
    principal::Principal,
};
pub(super) use hearth_provider_registry::*;
pub(super) use serde_json::Value;
pub(super) use serde_json::json;
pub(super) use std::{
    collections::BTreeSet, os::unix::fs::PermissionsExt, path::PathBuf, process::Command,
    time::Duration,
};
pub(super) use uuid::Uuid;

pub(super) struct Fixture {
    pub(super) db: TestDb,
    pub(super) keys: KeyFiles,
    pub(super) store: ProviderSessions,
    pub(super) thread: Uuid,
    pub(super) person: Uuid,
    pub(super) machine: Uuid,
    pub(super) team: Uuid,
}
pub(super) async fn fixture(api: ModelApi) -> Fixture {
    let db = TestDb::new().await;
    let c = db.connect().await;
    let person = Uuid::new_v4();
    let team = Uuid::new_v4();
    let host = Uuid::new_v4();
    let machine = Uuid::new_v4();
    let thread = Uuid::new_v4();
    c.execute("INSERT INTO users(id,oidc_issuer,oidc_subject,unix_name,unix_uid) VALUES($1,'test','person','alice',2000)",&[&person]).await.unwrap();
    c.execute(
        "INSERT INTO teams(id,slug,name) VALUES($1,'runtime','Runtime')",
        &[&team],
    )
    .await
    .unwrap();
    c.execute(
        "INSERT INTO team_members(team_id,user_id,role) VALUES($1,$2,'owner')",
        &[&team, &person],
    )
    .await
    .unwrap();
    c.execute("INSERT INTO hosts(id,name,ssh_user,ssh_address,ssh_port,ssh_host_key,region,arch) VALUES($1,'host','operator','localhost',22,'fixture-key','test','aarch64')",&[&host]).await.unwrap();
    c.execute("INSERT INTO machines(id,team_id,name,host_id,host_machine_name,image,vcpus,mem_mib,state) VALUES($1,$2,'dev',$3,'m-0123456789ab','ubuntu',1,512,'running')",&[&machine,&team,&host]).await.unwrap();
    c.execute(
        "INSERT INTO machine_grants(machine_id,user_id,role) VALUES($1,$2,'owner')",
        &[&machine, &person],
    )
    .await
    .unwrap();
    c.execute("INSERT INTO machine_accounts(machine_id,user_id,last_written_at) VALUES($1,$2,clock_timestamp())",&[&machine,&person]).await.unwrap();
    let registry = ProviderRegistry::synthetic_fixture_for_api(api);
    let binding = registry
        .resolve(&SelectionRequest {
            provider: Some(ProviderId::Synthetic),
            platform: Platform::LINUX_AARCH64,
            route: ModelRoute {
                id: "managed".into(),
                api,
                authorized: true,
            },
            authorized_providers: BTreeSet::from([ProviderId::Synthetic]),
            negotiated: Some(CapabilitySet::all()),
            policy: PolicySnapshot::new("policy-v1", CapabilitySet::all()).unwrap(),
            required: CapabilitySet::from([Capability::TextPrompt]),
        })
        .unwrap();
    let binding: serde_json::Value = serde_json::from_str(&binding.encode().unwrap()).unwrap();
    c.execute("INSERT INTO threads(id,team_id,machine_id,started_by,title,model,profile_digest,provider,provider_binding,workdir,state,lease_owner,lease_expires_at) VALUES($1,$2,$3,$4,'work','managed','fixture','synthetic',$5,'/home/alice/project','running','control-tests',clock_timestamp()+interval '5 minutes')",&[&thread,&team,&machine,&person,&binding]).await.unwrap();
    c.execute(
        "INSERT INTO machine_event_counters(machine_id,seq) VALUES($1,1)",
        &[&machine],
    )
    .await
    .unwrap();
    c.execute("INSERT INTO thread_events(thread_id,seq,machine_id,machine_seq,actor_kind,actor_user,kind,payload) VALUES($1,1,$2,1,'user',$3,'user.message',$4)",&[&thread,&machine,&person,&json!({"text":"work"})]).await.unwrap();
    c.execute(
        "UPDATE machine_event_counters SET seq=seq+1 WHERE machine_id=$1",
        &[&machine],
    )
    .await
    .unwrap();
    c.execute("INSERT INTO thread_events(thread_id,seq,machine_id,machine_seq,actor_kind,kind,payload) VALUES($1,2,$2,2,'system','turn.started','{}')",&[&thread,&machine]).await.unwrap();
    let store = ProviderSessions::new(
        db.pool.clone(),
        "control-tests",
        registry,
        Duration::from_secs(30),
    )
    .unwrap();
    Fixture {
        keys: KeyFiles::new(),
        db,
        store,
        thread,
        person,
        machine,
        team,
    }
}

pub(super) struct KeyFiles {
    pub(super) _dir: TempDir,
    pub(super) private: PathBuf,
    pub(super) public: PathBuf,
}
impl KeyFiles {
    fn new() -> Self {
        let dir = TempDir::new();
        std::fs::set_permissions(&dir.0, std::fs::Permissions::from_mode(0o700)).unwrap();
        let private = dir.0.join("gateway.pem");
        let public = dir.0.join("gateway.pub.pem");
        assert!(
            Command::new("/usr/bin/openssl")
                .args(["genpkey", "-algorithm", "ED25519", "-out"])
                .arg(&private)
                .status()
                .unwrap()
                .success()
        );
        assert!(
            Command::new("/usr/bin/openssl")
                .args(["pkey", "-in"])
                .arg(&private)
                .args(["-pubout", "-out"])
                .arg(&public)
                .status()
                .unwrap()
                .success()
        );
        std::fs::set_permissions(&private, std::fs::Permissions::from_mode(0o600)).unwrap();
        std::fs::set_permissions(&public, std::fs::Permissions::from_mode(0o644)).unwrap();
        Self {
            _dir: dir,
            private,
            public,
        }
    }
}
impl Fixture {
    pub(super) fn grants(&self) -> GatewayGrants {
        GatewayGrants::from_pem_files(
            self.db.pool.clone(),
            GatewayAccounting::new(self.db.pool.clone(), "control-tests").unwrap(),
            &self.keys.private,
            &self.keys.public,
        )
        .unwrap()
    }
}

pub(super) use axum::{
    Router,
    body::{Body, Bytes, to_bytes},
    extract::State,
    http::{HeaderMap, Request, Response, StatusCode},
};
pub(super) use http_body_util::BodyExt;
pub(super) use std::{collections::VecDeque, sync::Arc};
pub(super) use tokio::{
    net::TcpListener,
    sync::{Mutex, oneshot, watch},
    task::JoinHandle,
};
pub(super) use tower::ServiceExt;

#[derive(Clone)]
pub(super) struct Seen {
    pub(super) uri: String,
    pub(super) headers: HeaderMap,
    pub(super) body: Vec<u8>,
}
#[derive(Clone)]
pub(super) enum UpstreamReply {
    Fixed {
        status: StatusCode,
        headers: HeaderMap,
        body: Vec<u8>,
    },
    Stream {
        chunks: Vec<Vec<u8>>,
        stall: bool,
    },
}
pub(super) struct UpstreamState {
    pub(super) requests: Mutex<Vec<Seen>>,
    pub(super) reply: Mutex<UpstreamReply>,
    pub(super) closed: watch::Sender<usize>,
}
pub(super) struct Upstream {
    pub(super) url: String,
    pub(super) state: Arc<UpstreamState>,
    pub(super) stop: Option<oneshot::Sender<()>>,
    pub(super) task: Option<JoinHandle<()>>,
}
struct Wire {
    chunks: VecDeque<Vec<u8>>,
    stall: bool,
    closed: watch::Sender<usize>,
}
impl Drop for Wire {
    fn drop(&mut self) {
        self.closed.send_modify(|n| *n += 1);
    }
}
impl Upstream {
    pub(super) async fn start(reply: UpstreamReply) -> Self {
        let (closed, _) = watch::channel(0);
        let state = Arc::new(UpstreamState {
            requests: Mutex::new(Vec::new()),
            reply: Mutex::new(reply),
            closed,
        });
        let router = Router::new().fallback(upstream).with_state(state.clone());
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let (stop, stopped) = oneshot::channel();
        let task = tokio::spawn(async move {
            axum::serve(listener, router)
                .with_graceful_shutdown(async {
                    let _ = stopped.await;
                })
                .await
                .unwrap();
        });
        Self {
            url,
            state,
            stop: Some(stop),
            task: Some(task),
        }
    }
    pub(super) async fn seen(&self) -> Vec<Seen> {
        self.state.requests.lock().await.clone()
    }
    pub(super) async fn close(&mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        if let Some(mut task) = self.task.take() {
            let result = tokio::time::timeout(Duration::from_secs(5), &mut task).await;
            if result.is_err() {
                task.abort();
                let _ = task.await;
                panic!("test upstream did not join after proxy shutdown");
            }
            result.unwrap().unwrap();
        }
    }
}
impl Drop for Upstream {
    fn drop(&mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        if let Some(task) = self.task.take() {
            task.abort();
        }
    }
}
async fn upstream(
    State(state): State<Arc<UpstreamState>>,
    request: Request<Body>,
) -> Response<Body> {
    let (parts, body) = request.into_parts();
    let bytes = to_bytes(body, 10 * 1024 * 1024).await.unwrap();
    state.requests.lock().await.push(Seen {
        uri: parts.uri.to_string(),
        headers: parts.headers,
        body: bytes.to_vec(),
    });
    match state.reply.lock().await.clone() {
        UpstreamReply::Fixed {
            status,
            headers,
            body,
        } => {
            let mut response = Response::new(Body::from(body));
            *response.status_mut() = status;
            *response.headers_mut() = headers;
            response
        }
        UpstreamReply::Stream { chunks, stall } => {
            let wire = Wire {
                chunks: chunks.into(),
                stall,
                closed: state.closed.clone(),
            };
            let body =
                Body::from_stream(futures_util::stream::unfold(wire, |mut wire| async move {
                    if let Some(bytes) = wire.chunks.pop_front() {
                        Some((Ok::<_, std::io::Error>(Bytes::from(bytes)), wire))
                    } else if wire.stall {
                        std::future::pending().await
                    } else {
                        None
                    }
                }));
            Response::builder()
                .header("content-type", "text/event-stream")
                .body(body)
                .unwrap()
        }
    }
}
pub(super) fn completed() -> UpstreamReply {
    UpstreamReply::Stream{chunks:vec![b": ping\n\n".to_vec(),b"event: response.completed\ndata: {\"type\":\"response.completed\",\"response\":{\"object\":\"response\",\"status\":\"completed\",\"usage\":{\"input_tokens\":12,\"output_tokens\":3,\"total_tokens\":15}}}\n\n".to_vec()],stall:false}
}
pub(super) fn wire(reply: &UpstreamReply) -> Vec<u8> {
    match reply {
        UpstreamReply::Fixed { body, .. } => body.clone(),
        UpstreamReply::Stream { chunks, .. } => chunks.concat(),
    }
}
pub(super) fn limits() -> GatewayLimits {
    GatewayLimits {
        authority_poll: Duration::from_millis(25),
        idle_timeout: Duration::from_secs(2),
        ..GatewayLimits::default()
    }
}
impl Fixture {
    pub(super) async fn proxy(
        &self,
        upstream: &Upstream,
        api: ModelApi,
        limits: GatewayLimits,
    ) -> (GatewayProxy, String) {
        let config = self.config(upstream, api);
        self.proxy_config(config, limits).await
    }
    pub(super) async fn proxy_config(
        &self,
        config: ModelConfig,
        mut limits: GatewayLimits,
    ) -> (GatewayProxy, String) {
        limits.zstd_window_bytes = limits.zstd_window_bytes.min(limits.decoded_body_bytes);
        let models = Models::from_config(&[config], Some("managed"), None).unwrap();
        let accounting = GatewayAccounting::new(self.db.pool.clone(), "control-tests").unwrap();
        let who = Principal::User {
            id: self.person,
            instance_admin: false,
            via: hearth_control::principal::Via::Internal,
        };
        accounting
            .set_limit(&who, self.team, None, 100_000_000)
            .await
            .unwrap();
        accounting
            .set_limit(&who, self.team, Some(self.person), 100_000_000)
            .await
            .unwrap();
        let lease = self.store.begin(self.thread).await.unwrap();
        let token = self
            .grants()
            .mint(&lease)
            .await
            .unwrap()
            .token()
            .to_string();
        let proxy =
            GatewayProxy::for_machine(self.machine, self.grants(), accounting, models, limits)
                .unwrap();
        (proxy, token)
    }
    pub(super) fn config(&self, upstream: &Upstream, api: ModelApi) -> ModelConfig {
        let key = self.keys._dir.0.join("provider-key");
        std::fs::write(&key, "upstream-test-secret").unwrap();
        std::fs::set_permissions(&key, std::fs::Permissions::from_mode(0o600)).unwrap();
        ModelConfig {
            name: "managed".into(),
            kind: if api == ModelApi::AnthropicMessages {
                ModelKind::Anthropic
            } else {
                ModelKind::OpenaiResponses
            },
            base_url: format!("{}/v1", upstream.url),
            model: if api == ModelApi::AnthropicMessages {
                "claude-fixture".into()
            } else {
                "native-fixture".into()
            },
            key_file: Some(key),
            input_usd_per_mtok: 1.0,
            output_usd_per_mtok: 2.0,
            cache_read_usd_per_mtok: 1.0,
            cache_write_usd_per_mtok: 1.0,
            context_window_tokens: Some(10000),
            max_output_tokens: 1024,
            timeout_secs: 10,
            prompt_cache: None,
        }
    }
    pub(super) async fn counts(&self) -> (i64, i64) {
        let c = self.db.connect().await;
        (c.query_one("SELECT count(*) FROM model_calls WHERE thread_id=$1 AND purpose='gateway'",&[&self.thread]).await.unwrap().get(0),
         c.query_one("SELECT count(*) FROM gateway_finalizations f JOIN gateway_reservations r ON r.id=f.reservation_id WHERE r.thread_id=$1",&[&self.thread]).await.unwrap().get(0))
    }
}
pub(super) async fn send(
    proxy: &GatewayProxy,
    token: &str,
    method: &str,
    path: &str,
    body: Vec<u8>,
    headers: &[(&str, &str)],
) -> Response<Body> {
    let mut request = Request::builder()
        .method(method)
        .uri(path)
        .header("authorization", format!("Bearer {token}"))
        .header("content-type", "application/json");
    for (name, value) in headers {
        request = request.header(*name, *value);
    }
    tokio::time::timeout(
        Duration::from_secs(8),
        proxy
            .router()
            .oneshot(request.body(Body::from(body)).unwrap()),
    )
    .await
    .unwrap()
    .unwrap()
}
pub(super) async fn finish(
    proxy: &GatewayProxy,
    upstream: &mut Upstream,
) -> hearth_control::gateway_proxy::GatewayShutdownReport {
    let report = tokio::time::timeout(Duration::from_secs(8), proxy.shutdown())
        .await
        .unwrap()
        .unwrap();
    upstream.close().await;
    report
}
pub(super) fn request() -> Vec<u8> {
    br#"{  "model" : "native-fixture", "input":[{"role":"user","content":"hi"}], "stream":true,"max_output_tokens":32,"opaque":{"keep":"exact"} }"#.to_vec()
}

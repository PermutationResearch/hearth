//! The HTTP API. Authentication is a bearer session token from the sign-in
//! flow; every `/api/v1` handler resolves it to a [`Principal`] and calls the
//! same [`Control`] operations the tests drive, so authorization and audit
//! happen in one place.

use std::sync::Arc;

use axum::Json;
use axum::Router;
use axum::body::Bytes;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::{get, post, put};
use futures_util::{SinkExt, StreamExt};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

use crate::Error;
use crate::auth::{Auth, IdentityProvider};
use crate::authz::{MachineRole, TeamRole};
use crate::hostrpc::HostRpc;
use crate::principal::Principal;
use crate::service::{Control, MachineResize, NewMachine};

pub struct App<R: HostRpc, P: IdentityProvider> {
    pub control: Control<R>,
    pub auth: Auth<P>,
}

type Shared<R, P> = State<Arc<App<R, P>>>;

pub enum ApiError {
    Unauthenticated,
    Service(Error),
}

impl From<Error> for ApiError {
    fn from(err: Error) -> Self {
        ApiError::Service(err)
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let (status, message) = match self {
            ApiError::Unauthenticated => (
                StatusCode::UNAUTHORIZED,
                "sign in first: hearth login".to_string(),
            ),
            ApiError::Service(err) => match err {
                Error::Denied(m) => (StatusCode::FORBIDDEN, m),
                Error::NotFound(m) => (StatusCode::NOT_FOUND, m),
                Error::Conflict(m) => (StatusCode::CONFLICT, m),
                Error::Invalid(m) => (StatusCode::BAD_REQUEST, m),
                Error::Host(m) => (StatusCode::BAD_GATEWAY, m),
                Error::Internal(m) => {
                    // Internal details (SQL, paths) stay in the server log.
                    eprintln!("hearth-control: internal error: {m}");
                    (
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "internal error".to_string(),
                    )
                }
            },
        };
        (status, Json(json!({ "error": message }))).into_response()
    }
}

type ApiResult<T> = Result<T, ApiError>;

pub fn router<R: HostRpc + 'static, P: IdentityProvider + 'static>(app: Arc<App<R, P>>) -> Router {
    Router::new()
        .route("/auth/login", get(login::<R, P>))
        .route("/auth/callback", get(callback::<R, P>))
        .route("/auth/token", post(token::<R, P>))
        .route("/auth/logout", post(logout::<R, P>))
        .route("/api/v1/me", get(me::<R, P>))
        .route(
            "/api/v1/teams",
            get(teams::<R, P>).post(create_team::<R, P>),
        )
        .route("/api/v1/teams/{team}/members", post(add_member::<R, P>))
        .route("/api/v1/teams/{team}/audit", get(audit::<R, P>))
        .route(
            "/api/v1/teams/{team}/machines",
            get(list_machines::<R, P>).post(create_machine::<R, P>),
        )
        .route(
            "/api/v1/teams/{team}/machines/{machine}",
            get(show_machine::<R, P>).delete(delete_machine::<R, P>),
        )
        .route(
            "/api/v1/teams/{team}/machines/{machine}/start",
            post(start::<R, P>),
        )
        .route(
            "/api/v1/teams/{team}/machines/{machine}/stop",
            post(stop::<R, P>),
        )
        .route(
            "/api/v1/teams/{team}/machines/{machine}/resize",
            post(resize::<R, P>),
        )
        .route(
            "/api/v1/teams/{team}/machines/{machine}/clone",
            post(clone::<R, P>),
        )
        .route(
            "/api/v1/teams/{team}/machines/{machine}/tunnel",
            get(tunnel::<R, P>),
        )
        .route(
            "/api/v1/teams/{team}/machines/{machine}/ssh-cert",
            post(ssh_cert::<R, P>),
        )
        .route(
            "/api/v1/teams/{team}/machines/{machine}/grants/{email}",
            put(grant::<R, P>).delete(revoke::<R, P>),
        )
        .with_state(app)
}

fn bearer(headers: &HeaderMap) -> Option<&str> {
    headers
        .get(header::AUTHORIZATION)?
        .to_str()
        .ok()?
        .strip_prefix("Bearer ")
        .map(str::trim)
        .filter(|t| !t.is_empty())
}

async fn principal<R: HostRpc, P: IdentityProvider>(
    app: &App<R, P>,
    headers: &HeaderMap,
) -> ApiResult<Principal> {
    let token = bearer(headers).ok_or(ApiError::Unauthenticated)?;
    app.auth
        .authenticate(token)
        .await
        .map_err(|_| ApiError::Unauthenticated)
}

// ---- sign-in ---------------------------------------------------------------

#[derive(Deserialize)]
struct LoginQuery {
    redirect_uri: String,
    state: String,
    code_challenge: String,
    code_challenge_method: String,
}

async fn login<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    Query(q): Query<LoginQuery>,
) -> ApiResult<Redirect> {
    let url = app
        .auth
        .start_login(
            &q.redirect_uri,
            &q.state,
            &q.code_challenge,
            &q.code_challenge_method,
        )
        .await?;
    Ok(Redirect::to(&url))
}

#[derive(Deserialize)]
struct CallbackQuery {
    code: Option<String>,
    state: Option<String>,
    error: Option<String>,
}

/// The browser lands here; answers are plain text, never HTML built from
/// request data.
async fn callback<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    Query(q): Query<CallbackQuery>,
) -> Response {
    let text = |status: StatusCode, message: String| {
        (
            status,
            [(header::CONTENT_TYPE, "text/plain; charset=utf-8")],
            message,
        )
            .into_response()
    };
    if let Some(error) = q.error {
        return text(
            StatusCode::BAD_REQUEST,
            format!("Sign-in was refused by the identity provider: {error}"),
        );
    }
    let (Some(code), Some(state)) = (q.code, q.state) else {
        return text(StatusCode::BAD_REQUEST, "Missing code or state.".into());
    };
    match app.auth.finish_login(&state, &code).await {
        Ok(url) => Redirect::to(&url).into_response(),
        Err(err) => text(
            StatusCode::BAD_REQUEST,
            format!("Sign-in failed: {}", err.message()),
        ),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TokenRequest {
    code: String,
    code_verifier: String,
}

async fn token<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Json(req): Json<TokenRequest>,
) -> ApiResult<Json<Value>> {
    let agent = headers
        .get(header::USER_AGENT)
        .and_then(|v| v.to_str().ok());
    let session = app
        .auth
        .redeem(&req.code, &req.code_verifier, agent)
        .await?;
    Ok(Json(serde_json::to_value(session).map_err(Error::from)?))
}

async fn logout<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
) -> ApiResult<StatusCode> {
    let token = bearer(&headers).ok_or(ApiError::Unauthenticated)?;
    app.auth.logout(token).await?;
    Ok(StatusCode::NO_CONTENT)
}

// ---- people and teams ----------------------------------------------------

async fn me<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
) -> ApiResult<Json<Value>> {
    let token = bearer(&headers).ok_or(ApiError::Unauthenticated)?;
    let me = app
        .auth
        .me(token)
        .await
        .map_err(|_| ApiError::Unauthenticated)?;
    let teams = app.control.my_teams(&me.principal()).await?;
    Ok(Json(json!({ "user": me, "teams": teams })))
}

async fn teams<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
) -> ApiResult<Json<Value>> {
    let who = principal(&app, &headers).await?;
    Ok(Json(json!(app.control.my_teams(&who).await?)))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NewTeam {
    slug: String,
    name: String,
}

async fn create_team<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Json(req): Json<NewTeam>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    let who = principal(&app, &headers).await?;
    let team = app.control.create_team(&who, &req.slug, &req.name).await?;
    Ok((StatusCode::CREATED, Json(json!(team))))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NewMember {
    email: String,
    role: TeamRole,
}

async fn add_member<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Path(team): Path<String>,
    Json(req): Json<NewMember>,
) -> ApiResult<StatusCode> {
    let who = principal(&app, &headers).await?;
    let user = app.control.user_by_email(&req.email).await?;
    app.control.add_member(&who, &team, user, req.role).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
struct AuditQuery {
    limit: Option<i64>,
}

async fn audit<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Path(team): Path<String>,
    Query(q): Query<AuditQuery>,
) -> ApiResult<Json<Value>> {
    let who = principal(&app, &headers).await?;
    Ok(Json(json!(
        app.control
            .audit_log(&who, &team, q.limit.unwrap_or(100))
            .await?
    )))
}

// ---- machines ----------------------------------------------------------------

async fn list_machines<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Path(team): Path<String>,
) -> ApiResult<Json<Value>> {
    let who = principal(&app, &headers).await?;
    Ok(Json(json!(app.control.list_machines(&who, &team).await?)))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CreateMachine {
    name: String,
    image: String,
    #[serde(default = "default_vcpus")]
    vcpus: u8,
    #[serde(default = "default_mem")]
    mem_mib: u32,
    #[serde(default)]
    disk_gib: Option<u32>,
}

fn default_vcpus() -> u8 {
    2
}

fn default_mem() -> u32 {
    1024
}

async fn create_machine<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Path(team): Path<String>,
    Json(req): Json<CreateMachine>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    let who = principal(&app, &headers).await?;
    let spec = NewMachine {
        name: req.name,
        image: req.image,
        vcpus: req.vcpus,
        mem_mib: req.mem_mib,
        disk_gib: req.disk_gib,
    };
    let machine = app.control.create_machine(&who, &team, &spec).await?;
    Ok((StatusCode::CREATED, Json(json!(machine))))
}

async fn show_machine<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Path((team, machine)): Path<(String, String)>,
) -> ApiResult<Json<Value>> {
    let who = principal(&app, &headers).await?;
    Ok(Json(json!(
        app.control.show_machine(&who, &team, &machine).await?
    )))
}

async fn delete_machine<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Path((team, machine)): Path<(String, String)>,
) -> ApiResult<StatusCode> {
    let who = principal(&app, &headers).await?;
    app.control.delete_machine(&who, &team, &machine).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn start<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Path((team, machine)): Path<(String, String)>,
) -> ApiResult<Json<Value>> {
    let who = principal(&app, &headers).await?;
    Ok(Json(json!(
        app.control.start_machine(&who, &team, &machine).await?
    )))
}

async fn stop<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Path((team, machine)): Path<(String, String)>,
) -> ApiResult<Json<Value>> {
    let who = principal(&app, &headers).await?;
    Ok(Json(json!(
        app.control.stop_machine(&who, &team, &machine).await?
    )))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ResizeBody {
    vcpus: Option<u8>,
    mem_mib: Option<u32>,
    disk_gib: Option<u32>,
}

async fn resize<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Path((team, machine)): Path<(String, String)>,
    Json(req): Json<ResizeBody>,
) -> ApiResult<Json<Value>> {
    let who = principal(&app, &headers).await?;
    let resize = MachineResize {
        vcpus: req.vcpus,
        mem_mib: req.mem_mib,
        disk_gib: req.disk_gib,
    };
    Ok(Json(json!(
        app.control
            .resize_machine(&who, &team, &machine, resize)
            .await?
    )))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CloneBody {
    name: String,
}

async fn clone<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Path((team, machine)): Path<(String, String)>,
    Json(req): Json<CloneBody>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    let who = principal(&app, &headers).await?;
    let copy = app
        .control
        .clone_machine(&who, &team, &machine, &req.name)
        .await?;
    Ok((StatusCode::CREATED, Json(json!(copy))))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct GrantBody {
    role: MachineRole,
}

async fn grant<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Path((team, machine, email)): Path<(String, String, String)>,
    Json(req): Json<GrantBody>,
) -> ApiResult<StatusCode> {
    let who = principal(&app, &headers).await?;
    let user = app.control.user_by_email(&email).await?;
    app.control
        .grant(&who, &team, &machine, user, req.role)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn revoke<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Path((team, machine, email)): Path<(String, String, String)>,
) -> ApiResult<StatusCode> {
    let who = principal(&app, &headers).await?;
    let user = app.control.user_by_email(&email).await?;
    app.control.revoke(&who, &team, &machine, user).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CertRequest {
    public_key: String,
}

async fn ssh_cert<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Path((team, machine)): Path<(String, String)>,
    Json(req): Json<CertRequest>,
) -> ApiResult<Json<Value>> {
    let who = principal(&app, &headers).await?;
    let issued = app
        .control
        .issue_ssh_certificate(&who, &team, &machine, &req.public_key)
        .await?;
    Ok(Json(json!(issued)))
}

/// A WebSocket carrying one SSH connection to the machine's port 22. The
/// machine is started first if it is stopped; while the socket is open the
/// machine is not stopped for idleness. Binary frames carry the bytes.
async fn tunnel<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Path((team, machine)): Path<(String, String)>,
    ws: WebSocketUpgrade,
) -> ApiResult<Response> {
    let who = principal(&app, &headers).await?;
    let ticket = app.control.open_tunnel(&who, &team, &machine).await?;
    let addr = ticket.guest_addr;
    let tcp = tokio::time::timeout(std::time::Duration::from_secs(15), TcpStream::connect(addr))
        .await
        .map_err(|_| Error::Host(format!("{addr} did not answer")))?
        .map_err(|e| Error::Host(format!("{addr}: {e}")))?;
    Ok(ws.on_upgrade(move |socket| async move {
        splice(socket, tcp).await;
        ticket.close().await;
    }))
}

async fn splice(socket: WebSocket, tcp: TcpStream) {
    let (mut ws_tx, mut ws_rx) = socket.split();
    let (mut tcp_rx, mut tcp_tx) = tcp.into_split();
    let to_machine = async {
        while let Some(Ok(message)) = ws_rx.next().await {
            match message {
                Message::Binary(bytes) => {
                    if tcp_tx.write_all(&bytes).await.is_err() {
                        break;
                    }
                }
                Message::Close(_) => break,
                _ => {}
            }
        }
        let _ = tcp_tx.shutdown().await;
    };
    let to_client = async {
        let mut buf = vec![0u8; 32 * 1024];
        loop {
            match tcp_rx.read(&mut buf).await {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    if ws_tx
                        .send(Message::Binary(Bytes::copy_from_slice(&buf[..n])))
                        .await
                        .is_err()
                    {
                        break;
                    }
                }
            }
        }
        let _ = ws_tx.send(Message::Close(None)).await;
    };
    // Either side closing ends the tunnel.
    tokio::select! {
        _ = to_machine => {}
        _ = to_client => {}
    }
}

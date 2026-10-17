//! The HTTP API. Authentication is a bearer session token from the sign-in
//! flow; every `/api/v1` handler resolves it to a [`Principal`] and calls the
//! same [`Control`] operations the tests drive, so authorization and audit
//! happen in one place.

use std::sync::Arc;

use axum::Json;
use axum::Router;
use axum::body::Bytes;
use axum::extract::Request;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Path, Query, State};
use axum::http::Method;
use axum::http::{HeaderMap, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::{delete, get, patch, post, put};
use futures_util::{SinkExt, StreamExt};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

use crate::Error;
use crate::auth::{Auth, Finished, IdentityProvider, SessionKind, csrf_token};
use crate::authz::{MachineRole, TeamRole};
use crate::console::Console;
use crate::hostrpc::HostRpc;
use crate::principal::Principal;
use crate::secret::constant_time_eq;
use crate::service::{AuditFilter, Control, MachineResize, NewMachine};
use crate::service::{IssuedCertificate, TunnelTicket};
use crate::threads::{
    Live, MachineAccess, NewAsk, NewRoutine, NewTeammate, NewThread, RoutineChange, TeammateChange,
    Threads,
};

pub struct App<R: HostRpc, P: IdentityProvider> {
    pub control: Control<R>,
    pub auth: Auth<P>,
    pub web: Web,
    pub threads: Threads,
}

/// What the browser side needs to know about where it is served.
pub struct Web {
    /// `scheme://host[:port]` of `public_url`: the only Origin a cookie-
    /// authenticated request that changes state is accepted from.
    pub origin: String,
    /// Mark the session cookie `Secure` (public_url is https).
    pub secure_cookies: bool,
    pub console: Console,
}

impl Web {
    pub fn from_public_url(public_url: &str, console: Console) -> crate::Result<Web> {
        let url =
            url::Url::parse(public_url).map_err(|e| Error::Invalid(format!("public_url: {e}")))?;
        Ok(Web {
            origin: url.origin().ascii_serialization(),
            secure_cookies: url.scheme() == "https",
            console,
        })
    }
}

pub const SESSION_COOKIE: &str = "hearth_session";
pub const CSRF_HEADER: &str = "x-hearth-csrf";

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
        .route(
            "/api/v1/teams/{team}/members",
            get(list_members::<R, P>).post(add_member::<R, P>),
        )
        .route(
            "/api/v1/teams/{team}/members/{email}",
            patch(set_member_role::<R, P>).delete(remove_member::<R, P>),
        )
        .route(
            "/api/v1/teams/{team}/machines/{machine}/grants",
            get(list_grants::<R, P>),
        )
        .route(
            "/api/v1/me/sessions",
            get(my_sessions::<R, P>).delete(revoke_other_sessions::<R, P>),
        )
        .route("/api/v1/me/sessions/{id}", delete(revoke_session::<R, P>))
        .route("/api/v1/renders/{id}", get(show_render::<R, P>))
        .route("/api/v1/models", get(list_models::<R, P>))
        .route("/api/v1/me/notifications", get(my_notifications::<R, P>))
        .route(
            "/api/v1/me/notifications/read",
            post(read_notifications::<R, P>),
        )
        .route("/api/v1/me/certificates", get(my_certificates::<R, P>))
        .route("/api/v1/images", get(images::<R, P>))
        .route("/api/v1/teams/{team}/audit", get(audit::<R, P>))
        .route(
            "/api/v1/teams/{team}/machines",
            get(list_machines::<R, P>).post(create_machine::<R, P>),
        )
        .route(
            "/api/v1/teams/{team}/machines/{machine}",
            get(show_machine::<R, P>)
                .patch(configure_machine::<R, P>)
                .delete(delete_machine::<R, P>),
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
        .route(
            "/api/v1/teams/{team}/machines/{machine}/threads",
            get(list_threads::<R, P>).post(create_thread::<R, P>),
        )
        .route("/api/v1/teams/{team}/threads", get(team_threads::<R, P>))
        .route(
            "/api/v1/threads/{id}",
            get(show_thread::<R, P>).patch(patch_thread::<R, P>),
        )
        .route("/api/v1/threads/{id}/messages", post(post_message::<R, P>))
        .route("/api/v1/threads/{id}/cancel", post(cancel_thread::<R, P>))
        .route("/api/v1/threads/{id}/events", get(thread_events::<R, P>))
        .route(
            "/api/v1/threads/{id}/model-calls",
            get(thread_model_calls::<R, P>),
        )
        .route(
            "/api/v1/threads/{id}/tool-calls",
            get(thread_tool_calls::<R, P>),
        )
        .route(
            "/api/v1/threads/{id}/tool-calls/{call}/approve",
            post(approve_tool::<R, P>),
        )
        .route(
            "/api/v1/threads/{id}/tool-calls/{call}/deny",
            post(deny_tool::<R, P>),
        )
        .route(
            "/api/v1/teams/{team}/machines/{machine}/ahp",
            get(ahp_socket::<R, P>),
        )
        .route(
            "/api/v1/teams/{team}/machines/{machine}/tasks",
            get(list_tasks::<R, P>),
        )
        .route(
            "/api/v1/teams/{team}/machines/{machine}/tasks/{id}",
            get(show_task::<R, P>),
        )
        .route(
            "/api/v1/teams/{team}/machines/{machine}/tasks/{id}/release",
            post(release_task::<R, P>),
        )
        .route(
            "/api/v1/threads/{id}/changes",
            post(refresh_changes::<R, P>),
        )
        .route(
            "/api/v1/teams/{team}/machines/{machine}/worktrees",
            get(list_worktrees::<R, P>),
        )
        .route(
            "/api/v1/teams/{team}/machines/{machine}/worktrees/{id}/remove",
            post(remove_worktree::<R, P>),
        )
        .route(
            "/api/v1/teams/{team}/machines/{machine}/routines",
            get(list_routines::<R, P>).post(create_routine::<R, P>),
        )
        .route(
            "/api/v1/routines/{id}",
            patch(update_routine::<R, P>).delete(remove_routine::<R, P>),
        )
        .route("/api/v1/routines/{id}/run", post(run_routine::<R, P>))
        .route(
            "/api/v1/teams/{team}/teammates",
            get(list_teammates::<R, P>).post(create_teammate::<R, P>),
        )
        .route(
            "/api/v1/teams/{team}/teammates/{handle}",
            get(show_teammate::<R, P>)
                .patch(update_teammate::<R, P>)
                .delete(remove_teammate::<R, P>),
        )
        .route(
            "/api/v1/teams/{team}/teammates/{handle}/asks",
            post(ask_teammate::<R, P>),
        )
        .route(
            "/api/v1/teams/{team}/teammates/{handle}/asks/{id}/cancel",
            post(cancel_ask::<R, P>),
        )
        .route(
            "/api/v1/routines/{id}/firings",
            get(routine_firings::<R, P>),
        )
        .route("/api/v1/teams/{team}/papercuts", get(papercuts::<R, P>))
        .route(
            "/api/v1/teams/{team}/papercuts/{id}/resolve",
            post(resolve_papercut::<R, P>),
        )
        .route("/auth/web/login", get(web_login::<R, P>))
        .route("/auth/web/logout", post(web_logout::<R, P>))
        .route("/api/v1/csrf", get(csrf::<R, P>))
        .fallback(console_or_404::<R, P>)
        .layer(middleware::from_fn_with_state(app.clone(), guard::<R, P>))
        .with_state(app)
}

/// The one place cross-site requests are stopped. A request that carries the
/// session cookie (and no bearer token) is refused unless:
/// - it changes state or upgrades to a WebSocket, and its `Origin` is ours;
/// - it changes state, and it carries the session's CSRF token.
///
/// Bearer requests (the CLI) are not affected: browsers cannot attach that
/// header cross-site without a CORS preflight, which this server never grants.
async fn guard<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    request: Request,
    next: Next,
) -> Response {
    let headers = request.headers();
    if bearer(headers).is_none()
        && let Some(token) = session_cookie(headers)
    {
        let changes_state = !matches!(
            *request.method(),
            Method::GET | Method::HEAD | Method::OPTIONS
        );
        let upgrade = headers.contains_key(header::UPGRADE);
        if changes_state || upgrade {
            let origin = headers.get(header::ORIGIN).and_then(|v| v.to_str().ok());
            if origin != Some(app.web.origin.as_str()) {
                return refuse("cross-site request refused (Origin)");
            }
        }
        if changes_state {
            let sent = headers
                .get(CSRF_HEADER)
                .and_then(|v| v.to_str().ok())
                .unwrap_or("");
            if !constant_time_eq(sent, &csrf_token(&token)) {
                return refuse("missing or wrong CSRF token");
            }
        }
    }
    next.run(request).await
}

fn refuse(message: &str) -> Response {
    (StatusCode::FORBIDDEN, Json(json!({ "error": message }))).into_response()
}

fn session_cookie(headers: &HeaderMap) -> Option<String> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .filter_map(|pair| pair.trim().split_once('='))
        .find(|(name, _)| *name == SESSION_COOKIE)
        .map(|(_, value)| value.to_string())
        .filter(|v| !v.is_empty())
}

/// The caller's session token and the kind it must be.
fn credential(headers: &HeaderMap) -> Option<(String, SessionKind)> {
    match bearer(headers) {
        Some(token) => Some((token.to_string(), SessionKind::Cli)),
        None => session_cookie(headers).map(|t| (t, SessionKind::Web)),
    }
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

pub(crate) async fn principal<R: HostRpc, P: IdentityProvider>(
    app: &App<R, P>,
    headers: &HeaderMap,
) -> ApiResult<Principal> {
    let (token, kind) = credential(headers).ok_or(ApiError::Unauthenticated)?;
    app.auth
        .authenticate(&token, kind)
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
    headers: HeaderMap,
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
    let agent = headers
        .get(header::USER_AGENT)
        .and_then(|v| v.to_str().ok());
    match app.auth.finish_login(&state, &code, agent).await {
        Ok(Finished::Cli { redirect }) => Redirect::to(&redirect).into_response(),
        Ok(Finished::Web { session, return_to }) => {
            let cookie =
                session_cookie_header(&app.web, &session.token, app.auth.session_seconds());
            ([(header::SET_COOKIE, cookie)], Redirect::to(&return_to)).into_response()
        }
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

#[derive(Deserialize)]
struct WebLoginQuery {
    return_to: Option<String>,
}

/// Browser sign-in: off to the provider, then back to `return_to` (a path on
/// this site) with the session cookie set.
async fn web_login<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    Query(q): Query<WebLoginQuery>,
) -> ApiResult<Redirect> {
    let url = app
        .auth
        .start_web_login(q.return_to.as_deref().unwrap_or("/"))
        .await?;
    Ok(Redirect::to(&url))
}

/// Revoke the browser session and clear the cookie. Reaching here already
/// passed the Origin and CSRF checks in [`guard`].
async fn web_logout<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
) -> ApiResult<Response> {
    let token = session_cookie(&headers).ok_or(ApiError::Unauthenticated)?;
    app.auth.logout(&token).await?;
    let clear = session_cookie_header(&app.web, "", 0);
    Ok(([(header::SET_COOKIE, clear)], StatusCode::NO_CONTENT).into_response())
}

/// The CSRF token for the caller's browser session. Same-origin pages can
/// read the reply; other sites cannot (no CORS headers are ever sent).
async fn csrf<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
) -> ApiResult<Json<Value>> {
    let token = session_cookie(&headers).ok_or(ApiError::Unauthenticated)?;
    app.auth
        .authenticate(&token, SessionKind::Web)
        .await
        .map_err(|_| ApiError::Unauthenticated)?;
    Ok(Json(json!({ "csrf": csrf_token(&token) })))
}

fn session_cookie_header(web: &Web, token: &str, max_age: i64) -> String {
    format!(
        "{SESSION_COOKIE}={token}; Path=/; HttpOnly; SameSite=Lax; Max-Age={max_age}{}",
        if web.secure_cookies { "; Secure" } else { "" }
    )
}

/// Anything that is not an API route: the console's files for a GET, a JSON
/// 404 under `/api` and `/auth` (never the console's index page).
async fn console_or_404<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    method: Method,
    uri: axum::http::Uri,
) -> Response {
    let path = uri.path();
    if path.starts_with("/api/")
        || path.starts_with("/auth/")
        || !matches!(method, Method::GET | Method::HEAD)
    {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({ "error": "no such route" })),
        )
            .into_response();
    }
    app.web.console.serve(path)
}

// ---- people and teams ----------------------------------------------------

async fn me<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
) -> ApiResult<Json<Value>> {
    let (token, kind) = credential(&headers).ok_or(ApiError::Unauthenticated)?;
    let me = app
        .auth
        .me(&token, kind)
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
    machine: Option<String>,
    actor: Option<String>,
    outcome: Option<String>,
    before: Option<i64>,
}

async fn audit<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Path(team): Path<String>,
    Query(q): Query<AuditQuery>,
) -> ApiResult<Json<Value>> {
    let who = principal(&app, &headers).await?;
    let filter = AuditFilter {
        machine: q.machine,
        actor: q.actor,
        outcome: q.outcome,
        before: q.before,
        limit: q.limit.unwrap_or(100),
    };
    Ok(Json(json!(
        app.control.audit_log(&who, &team, &filter).await?
    )))
}

// ---- machines ----------------------------------------------------------------

async fn list_machines<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Path(team): Path<String>,
) -> ApiResult<Json<Value>> {
    let who = principal(&app, &headers).await?;
    let machines = app.control.list_machines(&who, &team).await?;
    Ok(Json(json!(with_roles(&app, &who, machines).await?)))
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
    let m = app.control.show_machine(&who, &team, &machine).await?;
    let mut list = with_roles(&app, &who, vec![m]).await?;
    Ok(Json(list.remove(0)))
}

/// Machines as JSON, each with the caller's effective `my_role`.
async fn with_roles<R: HostRpc, P: IdentityProvider>(
    app: &App<R, P>,
    who: &Principal,
    machines: Vec<crate::registry::Machine>,
) -> ApiResult<Vec<Value>> {
    let roles = app.control.my_roles(who, &machines).await?;
    Ok(machines
        .into_iter()
        .map(|m| {
            let role = roles
                .get(&m.id)
                .map(|r| crate::registry::machine_role_str(*r));
            let mut v = json!(m);
            v["my_role"] = json!(role);
            v
        })
        .collect())
}

async fn images<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
) -> ApiResult<Json<Value>> {
    let who = principal(&app, &headers).await?;
    Ok(Json(json!(app.control.list_images(&who).await?)))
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

async fn list_members<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Path(team): Path<String>,
) -> ApiResult<Json<Value>> {
    let who = principal(&app, &headers).await?;
    Ok(Json(json!(app.control.list_members(&who, &team).await?)))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RoleBody {
    role: TeamRole,
}

async fn set_member_role<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Path((team, email)): Path<(String, String)>,
    Json(req): Json<RoleBody>,
) -> ApiResult<StatusCode> {
    let who = principal(&app, &headers).await?;
    let user = app.control.user_by_email(&email).await?;
    app.control
        .set_member_role(&who, &team, user, req.role)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn remove_member<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Path((team, email)): Path<(String, String)>,
) -> ApiResult<StatusCode> {
    let who = principal(&app, &headers).await?;
    let user = app.control.user_by_email(&email).await?;
    app.control.remove_member(&who, &team, user).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn list_grants<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Path((team, machine)): Path<(String, String)>,
) -> ApiResult<Json<Value>> {
    let who = principal(&app, &headers).await?;
    Ok(Json(json!(
        app.control.list_grants(&who, &team, &machine).await?
    )))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct MachineSettings {
    idle_stop_minutes: Option<i32>,
}

async fn configure_machine<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Path((team, machine)): Path<(String, String)>,
    Json(req): Json<MachineSettings>,
) -> ApiResult<Json<Value>> {
    let who = principal(&app, &headers).await?;
    let m = app
        .control
        .configure_machine(&who, &team, &machine, req.idle_stop_minutes)
        .await?;
    Ok(Json(json!(m)))
}

/// The caller's user id and the token of this request.
async fn me_and_token<R: HostRpc, P: IdentityProvider>(
    app: &App<R, P>,
    headers: &HeaderMap,
) -> ApiResult<(uuid::Uuid, String)> {
    let (token, kind) = credential(headers).ok_or(ApiError::Unauthenticated)?;
    let me = app
        .auth
        .me(&token, kind)
        .await
        .map_err(|_| ApiError::Unauthenticated)?;
    Ok((me.id, token))
}

async fn my_sessions<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
) -> ApiResult<Json<Value>> {
    let (user, token) = me_and_token(&app, &headers).await?;
    Ok(Json(json!(app.auth.sessions(user, &token).await?)))
}

async fn revoke_session<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Path(id): Path<uuid::Uuid>,
) -> ApiResult<StatusCode> {
    let (user, _) = me_and_token(&app, &headers).await?;
    app.auth.revoke_session(user, id).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn revoke_other_sessions<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
) -> ApiResult<Json<Value>> {
    let (user, token) = me_and_token(&app, &headers).await?;
    let revoked = app.auth.revoke_other_sessions(user, &token).await?;
    Ok(Json(json!({ "revoked": revoked })))
}

#[derive(Deserialize)]
struct LimitQuery {
    limit: Option<i64>,
}

async fn my_certificates<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Query(q): Query<LimitQuery>,
) -> ApiResult<Json<Value>> {
    let who = principal(&app, &headers).await?;
    Ok(Json(json!(
        app.control
            .my_certificates(&who, q.limit.unwrap_or(100))
            .await?
    )))
}

// ---- threads -------------------------------------------------------------------

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CreateThreadBody {
    message: String,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    model: Option<String>,
    #[serde(default)]
    token_budget: Option<i64>,
    #[serde(default)]
    mode: Option<String>,
    #[serde(default)]
    workdir: Option<String>,
    #[serde(default)]
    verify: Option<String>,
}

async fn create_thread<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Path((team, machine)): Path<(String, String)>,
    Json(req): Json<CreateThreadBody>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    let who = principal(&app, &headers).await?;
    let thread = app
        .threads
        .create(
            &app.control,
            &who,
            &team,
            &machine,
            NewThread {
                message: req.message,
                title: req.title,
                model: req.model,
                token_budget: req.token_budget,
                mode: req.mode,
                workdir: req.workdir,
                verify: req.verify,
                id: None,
                turn_id: None,
            },
        )
        .await?;
    Ok((StatusCode::CREATED, Json(json!(thread))))
}

async fn list_threads<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Path((team, machine)): Path<(String, String)>,
) -> ApiResult<Json<Value>> {
    let who = principal(&app, &headers).await?;
    Ok(Json(json!(
        app.threads
            .list(&app.control, &who, &team, &machine)
            .await?
    )))
}

async fn team_threads<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Path(team): Path<String>,
) -> ApiResult<Json<Value>> {
    let who = principal(&app, &headers).await?;
    Ok(Json(json!(
        app.threads.list_team(&app.control, &who, &team).await?
    )))
}

async fn show_thread<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Path(id): Path<uuid::Uuid>,
) -> ApiResult<Json<Value>> {
    let who = principal(&app, &headers).await?;
    Ok(Json(json!(app.threads.show(&app.control, &who, id).await?)))
}

/// Each field is changed only when present; `"token_budget": null` removes
/// the budget.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PatchThreadBody {
    #[serde(default, deserialize_with = "present")]
    token_budget: Option<Option<i64>>,
    #[serde(default)]
    mode: Option<String>,
}

fn present<'de, D, T>(d: D) -> Result<Option<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    T::deserialize(d).map(Some)
}

async fn patch_thread<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Path(id): Path<uuid::Uuid>,
    Json(req): Json<PatchThreadBody>,
) -> ApiResult<Json<Value>> {
    let who = principal(&app, &headers).await?;
    if req.token_budget.is_none() && req.mode.is_none() {
        return Err(Error::Invalid("nothing to change: send token_budget or mode".into()).into());
    }
    let mut thread = None;
    if let Some(mode) = &req.mode {
        thread = Some(app.threads.set_mode(&app.control, &who, id, mode).await?);
    }
    if let Some(budget) = req.token_budget {
        thread = Some(
            app.threads
                .set_budget(&app.control, &who, id, budget)
                .await?,
        );
    }
    Ok(Json(json!(thread)))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct MessageBody {
    text: String,
}

async fn post_message<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Path(id): Path<uuid::Uuid>,
    Json(req): Json<MessageBody>,
) -> ApiResult<StatusCode> {
    let who = principal(&app, &headers).await?;
    app.threads
        .message(&app.control, &who, id, &req.text)
        .await?;
    Ok(StatusCode::ACCEPTED)
}

async fn cancel_thread<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Path(id): Path<uuid::Uuid>,
) -> ApiResult<StatusCode> {
    let who = principal(&app, &headers).await?;
    app.threads.cancel(&app.control, &who, id).await?;
    Ok(StatusCode::ACCEPTED)
}

async fn thread_model_calls<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Path(id): Path<uuid::Uuid>,
) -> ApiResult<Json<Value>> {
    let who = principal(&app, &headers).await?;
    Ok(Json(json!(
        app.threads.model_calls(&app.control, &who, id).await?
    )))
}

async fn thread_tool_calls<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Path(id): Path<uuid::Uuid>,
) -> ApiResult<Json<Value>> {
    let who = principal(&app, &headers).await?;
    Ok(Json(json!(
        app.threads.tool_calls(&app.control, &who, id).await?
    )))
}

async fn approve_tool<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Path((id, call)): Path<(uuid::Uuid, String)>,
) -> ApiResult<StatusCode> {
    let who = principal(&app, &headers).await?;
    app.threads
        .decide(&app.control, &who, id, &call, true)
        .await?;
    Ok(StatusCode::ACCEPTED)
}

async fn deny_tool<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Path((id, call)): Path<(uuid::Uuid, String)>,
) -> ApiResult<StatusCode> {
    let who = principal(&app, &headers).await?;
    app.threads
        .decide(&app.control, &who, id, &call, false)
        .await?;
    Ok(StatusCode::ACCEPTED)
}

#[derive(Deserialize)]
struct PapercutQuery {
    #[serde(default)]
    all: bool,
}

async fn papercuts<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Path(team): Path<String>,
    Query(q): Query<PapercutQuery>,
) -> ApiResult<Json<Value>> {
    let who = principal(&app, &headers).await?;
    Ok(Json(json!(
        app.control.papercuts(&who, &team, q.all).await?
    )))
}

async fn refresh_changes<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Path(id): Path<uuid::Uuid>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    let who = principal(&app, &headers).await?;
    let event = app.threads.refresh_changes(&app.control, &who, id).await?;
    Ok((StatusCode::CREATED, Json(json!(event))))
}

async fn list_worktrees<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Path((team, machine)): Path<(String, String)>,
) -> ApiResult<Json<Value>> {
    let who = principal(&app, &headers).await?;
    Ok(Json(json!(
        app.threads
            .worktrees(&app.control, &who, &team, &machine)
            .await?
    )))
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct RemoveWorktreeBody {
    #[serde(default)]
    force: bool,
}

async fn remove_worktree<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Path((team, machine, id)): Path<(String, String, i64)>,
    body: Option<Json<RemoveWorktreeBody>>,
) -> ApiResult<StatusCode> {
    let who = principal(&app, &headers).await?;
    let force = body.map(|Json(b)| b.force).unwrap_or_default();
    app.threads
        .remove_worktree(&app.control, &who, &team, &machine, id, force)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn list_routines<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Path((team, machine)): Path<(String, String)>,
) -> ApiResult<Json<Value>> {
    let who = principal(&app, &headers).await?;
    Ok(Json(json!(
        app.threads
            .routines(&app.control, &who, &team, &machine)
            .await?
    )))
}

async fn create_routine<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Path((team, machine)): Path<(String, String)>,
    Json(req): Json<NewRoutine>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    let who = principal(&app, &headers).await?;
    let routine = app
        .threads
        .create_routine(&app.control, &who, &team, &machine, req)
        .await?;
    Ok((StatusCode::CREATED, Json(routine)))
}

async fn update_routine<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Path(id): Path<uuid::Uuid>,
    Json(req): Json<RoutineChange>,
) -> ApiResult<Json<Value>> {
    let who = principal(&app, &headers).await?;
    Ok(Json(
        app.threads
            .update_routine(&app.control, &who, id, req)
            .await?,
    ))
}

async fn remove_routine<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Path(id): Path<uuid::Uuid>,
) -> ApiResult<StatusCode> {
    let who = principal(&app, &headers).await?;
    app.threads.remove_routine(&app.control, &who, id).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn run_routine<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Path(id): Path<uuid::Uuid>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    let who = principal(&app, &headers).await?;
    let thread = app.threads.run_routine(&app.control, &who, id).await?;
    Ok((StatusCode::CREATED, Json(json!({"thread": thread}))))
}

async fn routine_firings<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Path(id): Path<uuid::Uuid>,
) -> ApiResult<Json<Value>> {
    let who = principal(&app, &headers).await?;
    Ok(Json(json!(
        app.threads.routine_firings(&app.control, &who, id).await?
    )))
}

async fn list_teammates<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Path(team): Path<String>,
) -> ApiResult<Json<Value>> {
    let who = principal(&app, &headers).await?;
    Ok(Json(json!(
        app.threads.teammates(&app.control, &who, &team).await?
    )))
}

async fn create_teammate<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Path(team): Path<String>,
    Json(req): Json<NewTeammate>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    let who = principal(&app, &headers).await?;
    let mate = app
        .threads
        .create_teammate(&app.control, &who, &team, req)
        .await?;
    Ok((StatusCode::CREATED, Json(mate)))
}

async fn show_teammate<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Path((team, handle)): Path<(String, String)>,
) -> ApiResult<Json<Value>> {
    let who = principal(&app, &headers).await?;
    Ok(Json(
        app.threads
            .teammate(&app.control, &who, &team, &handle)
            .await?,
    ))
}

async fn update_teammate<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Path((team, handle)): Path<(String, String)>,
    Json(req): Json<TeammateChange>,
) -> ApiResult<Json<Value>> {
    let who = principal(&app, &headers).await?;
    Ok(Json(
        app.threads
            .update_teammate(&app.control, &who, &team, &handle, req)
            .await?,
    ))
}

async fn remove_teammate<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Path((team, handle)): Path<(String, String)>,
) -> ApiResult<StatusCode> {
    let who = principal(&app, &headers).await?;
    app.threads
        .remove_teammate(&app.control, &who, &team, &handle)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn ask_teammate<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Path((team, handle)): Path<(String, String)>,
    Json(req): Json<NewAsk>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    let who = principal(&app, &headers).await?;
    let ask = app
        .threads
        .ask_teammate(&app.control, &who, &team, &handle, req)
        .await?;
    Ok((StatusCode::CREATED, Json(ask)))
}

async fn cancel_ask<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Path((team, handle, id)): Path<(String, String, i64)>,
) -> ApiResult<Json<Value>> {
    let who = principal(&app, &headers).await?;
    Ok(Json(
        app.threads
            .cancel_ask(&app.control, &who, &team, &handle, id)
            .await?,
    ))
}

/// A page an agent showed (C2-D3), sandboxed and network-free by its CSP.
async fn show_render<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Path(id): Path<i64>,
) -> ApiResult<Response> {
    let who = principal(&app, &headers).await?;
    let html = app.threads.render(&app.control, &who, id).await?;
    let mut response = crate::renders::with_bootstrap(&html).into_response();
    crate::renders::headers(response.headers_mut());
    Ok(response)
}

/// The models threads may use, and the default.
async fn list_models<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
) -> ApiResult<Json<Value>> {
    principal(&app, &headers).await?;
    Ok(Json(json!({
        "models": app.threads.model_names(),
        "default": app.threads.default_model(),
    })))
}

async fn my_notifications<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Query(q): Query<AllQuery>,
) -> ApiResult<Json<Value>> {
    let who = principal(&app, &headers).await?;
    Ok(Json(app.threads.notifications(&who, q.all).await?))
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct ReadBody {
    /// These notifications; all unread ones when absent.
    #[serde(default)]
    ids: Option<Vec<i64>>,
}

async fn read_notifications<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    body: Option<Json<ReadBody>>,
) -> ApiResult<Json<Value>> {
    let who = principal(&app, &headers).await?;
    let ids = body.and_then(|Json(b)| b.ids);
    let n = app.threads.read_notifications(&who, ids).await?;
    Ok(Json(json!({"read": n})))
}

#[derive(Deserialize)]
struct AllQuery {
    #[serde(default)]
    all: bool,
}

async fn list_tasks<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Path((team, machine)): Path<(String, String)>,
    Query(q): Query<AllQuery>,
) -> ApiResult<Json<Value>> {
    let who = principal(&app, &headers).await?;
    Ok(Json(json!(
        app.control.tasks(&who, &team, &machine, q.all).await?
    )))
}

async fn show_task<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Path((team, machine, id)): Path<(String, String, i64)>,
) -> ApiResult<Json<Value>> {
    let who = principal(&app, &headers).await?;
    Ok(Json(app.control.task(&who, &team, &machine, id).await?))
}

async fn release_task<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Path((team, machine, id)): Path<(String, String, i64)>,
) -> ApiResult<StatusCode> {
    let who = principal(&app, &headers).await?;
    app.control.release_task(&who, &team, &machine, id).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ResolveBody {
    note: String,
}

async fn resolve_papercut<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Path((team, id)): Path<(String, i64)>,
    Json(req): Json<ResolveBody>,
) -> ApiResult<StatusCode> {
    let who = principal(&app, &headers).await?;
    app.control
        .resolve_papercut(&who, &team, id, &req.note)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

/// The machine's agent over the Agent Host Protocol (`ahp_host`). Watching
/// needs viewer on the machine; each action checks its own permission.
async fn ahp_socket<R: HostRpc + 'static, P: IdentityProvider + 'static>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Path((team, machine)): Path<(String, String)>,
    ws: WebSocketUpgrade,
) -> ApiResult<Response> {
    let who = principal(&app, &headers).await?;
    let (record, _, _) = app
        .control
        .machine_for(&who, &team, &machine, crate::authz::Action::ViewThread)
        .await?;
    let ids = (record.team_id, record.id);
    Ok(ws.on_upgrade(move |socket| {
        crate::ahp_host::serve(app, headers, who, team, machine, ids, socket)
    }))
}

/// The thread runner reaches machines the way a person's tunnel does, as
/// the thread's starter.
#[async_trait::async_trait]
impl<R: HostRpc + 'static, P: IdentityProvider + 'static> MachineAccess for App<R, P> {
    async fn open(
        &self,
        who: &Principal,
        team: &str,
        machine: &str,
    ) -> crate::Result<TunnelTicket> {
        self.control.open_tunnel(who, team, machine).await
    }

    async fn certificate(
        &self,
        who: &Principal,
        team: &str,
        machine: &str,
        public_key: &str,
        thread: uuid::Uuid,
        call: &str,
    ) -> crate::Result<IssuedCertificate> {
        self.control
            .issue_agent_certificate(who, team, machine, public_key, thread, call)
            .await
    }

    async fn allowed(
        &self,
        who: &Principal,
        team: &str,
        machine: &str,
        action: crate::authz::Action,
    ) -> crate::Result<()> {
        self.control
            .machine_for(who, team, machine, action)
            .await
            .map(|_| ())
    }

    async fn dispatch_teammate(&self, mate: uuid::Uuid) -> crate::Result<bool> {
        self.threads.dispatch_teammate(&self.control, mate).await
    }

    async fn record(
        &self,
        who: &Principal,
        action: crate::authz::Action,
        team: uuid::Uuid,
        machine: uuid::Uuid,
        detail: Value,
    ) -> crate::Result<()> {
        self.control
            .record_ok(who, action, Some(team), Some(machine), detail)
            .await
    }
}

#[derive(Deserialize)]
struct AfterQuery {
    after: Option<i64>,
}

/// The thread as server-sent events: every stored event after `after` (or
/// the `Last-Event-ID` a reconnecting browser sends), then live ones as they
/// happen. Stored events carry their `seq` as the SSE id; `delta` events are
/// the model's text streaming and carry none. A client that falls too far
/// behind gets `resync` and reconnects from its last id.
async fn thread_events<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Path(id): Path<uuid::Uuid>,
    Query(q): Query<AfterQuery>,
) -> ApiResult<Response> {
    use axum::response::sse::{Event, KeepAlive, Sse};
    use tokio::sync::broadcast::error::RecvError;

    let who = principal(&app, &headers).await?;
    let last_event_id = headers
        .get("last-event-id")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse::<i64>().ok());
    let after = q.after.or(last_event_id).unwrap_or(0).max(0);
    let (stored, receiver) = app.threads.subscribe(&app.control, &who, id, after).await?;
    let last = stored.last().map_or(after, |e| e.seq);
    let sse = |live: &Live| -> Event {
        match live {
            Live::Event(e) => Event::default()
                .id(e.seq.to_string())
                .event("event")
                .json_data(e)
                .unwrap_or_default(),
            Live::Delta { text } => Event::default()
                .event("delta")
                .json_data(json!({ "text": text }))
                .unwrap_or_default(),
        }
    };
    let replay = futures_util::stream::iter(
        stored
            .into_iter()
            .map(move |e| Ok::<_, std::convert::Infallible>(sse(&Live::Event(e)))),
    );
    let live = futures_util::stream::unfold(Some((receiver, last)), move |state| async move {
        let (mut receiver, last) = state?;
        loop {
            match receiver.recv().await {
                Ok(Live::Event(e)) if e.seq <= last => continue,
                Ok(Live::Event(e)) => {
                    let seq = e.seq;
                    return Some((Ok(sse(&Live::Event(e))), Some((receiver, seq))));
                }
                Ok(delta) => return Some((Ok(sse(&delta)), Some((receiver, last)))),
                Err(RecvError::Lagged(_)) => {
                    let resync = Event::default().event("resync").data(last.to_string());
                    return Some((Ok(resync), None));
                }
                Err(RecvError::Closed) => return None,
            }
        }
    });
    Ok(Sse::new(replay.chain(live))
        .keep_alive(KeepAlive::default())
        .into_response())
}

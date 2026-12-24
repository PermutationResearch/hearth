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
use crate::authz::{Action, MachineRole, TeamRole};
use crate::console::Console;
use crate::db::GenericClient;
use crate::hostrpc::HostRpc;
use crate::notes::Decision;
use crate::principal::Principal;
use crate::secret::constant_time_eq;
use crate::service::{AuditFilter, Control, EmailScope, MachineResize, NewMachine};
use crate::service::{IssuedCertificate, TunnelTicket};
use crate::threads::{
    DecisionKind, Live, MachineAccess, NewAsk, NewBoard, NewGoal, NewGoalRun, NewLoop, NewPost,
    NewRoutine, NewRun, NewTeammate, NewThread, Revert, RoutineChange, StartTask, Successor,
    TeammateChange, Threads,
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
    /// The bearer token `/metrics` requires; `None` leaves it unserved.
    pub metrics_token: Option<String>,
}

impl Web {
    pub fn from_public_url(public_url: &str, console: Console) -> crate::Result<Web> {
        let url =
            url::Url::parse(public_url).map_err(|e| Error::Invalid(format!("public_url: {e}")))?;
        Ok(Web {
            origin: url.origin().ascii_serialization(),
            secure_cookies: url.scheme() == "https",
            console,
            metrics_token: None,
        })
    }
}

pub const SESSION_COOKIE: &str = "hearth_session";
pub(crate) const LOGIN_STATE_COOKIE: &str = "hearth_login_state";
pub const CSRF_HEADER: &str = "x-hearth-csrf";

type Shared<R, P> = State<Arc<App<R, P>>>;

pub enum ApiError {
    Unauthenticated,
    Service(Error),
    /// A token asked to approve: here is where a person can.
    DecisionLink(String),
}

impl From<Error> for ApiError {
    fn from(err: Error) -> Self {
        ApiError::Service(err)
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let (status, message) = match self {
            ApiError::DecisionLink(url) => {
                return (
                    StatusCode::FORBIDDEN,
                    Json(json!({
                        "error": format!("Approving needs a browser: a CLI token cannot do this. Open {url}"),
                        "code": "browser_required",
                        "decision_url": url,
                    })),
                )
                    .into_response();
            }
            ApiError::Service(Error::BrowserRequired(m)) => {
                return (
                    StatusCode::FORBIDDEN,
                    Json(json!({"error": m, "code": "browser_required"})),
                )
                    .into_response();
            }
            ApiError::Service(Error::RecentSignInRequired(m)) => {
                return (
                    StatusCode::FORBIDDEN,
                    Json(json!({"error": m, "code": "recent_sign_in_required"})),
                )
                    .into_response();
            }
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
                Error::TooMany(m) => (StatusCode::TOO_MANY_REQUESTS, m),
                Error::BrowserRequired(m) | Error::RecentSignInRequired(m) => {
                    (StatusCode::FORBIDDEN, m)
                }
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
        .route(
            "/hooks/github/issues",
            post(github_issue_delivery::<R, P>)
                .layer(axum::extract::DefaultBodyLimit::max(262_144)),
        )
        .merge(crate::threads::app_ingest::routes::<R, P>())
        .merge(crate::pact::http::routes::<R, P>())
        .merge(crate::fleet::http::router::<R, P>())
        .merge(crate::upstream::http::routes::<R, P>())
        .merge(crate::heartbox::http::routes::<R, P>())
        .merge(crate::specs::http::routes::<R, P>())
        .merge(crate::review::http::routes::<R, P>())
        .merge(crate::ui_profiles::http::routes::<R, P>())
        .merge(crate::wallets::http::routes::<R, P>())
        .merge(crate::commerce::http::routes::<R, P>())
        .route(
            "/api/v1/job-reconciliations",
            get(get_job_reconciliation::<R, P>).post(reconcile_job::<R, P>),
        )
        .route(
            "/api/v1/compaction-authorizations",
            post(authorize_future_compaction::<R, P>),
        )
        .route("/healthz", get(healthz))
        .route("/readyz", get(readyz::<R, P>))
        .route("/metrics", get(metrics::<R, P>))
        .route("/auth/login", get(login::<R, P>))
        .route("/auth/callback", get(callback::<R, P>))
        .route("/auth/token", post(token::<R, P>))
        .route("/auth/logout", post(logout::<R, P>))
        .route("/api/v1/me", get(me::<R, P>))
        .route(
            "/api/v1/me/chatgpt-plan",
            get(chatgpt_plan_status::<R, P>).delete(chatgpt_plan_disconnect::<R, P>),
        )
        .route(
            "/api/v1/me/chatgpt-plan/start",
            post(chatgpt_plan_start::<R, P>),
        )
        .route(
            "/api/v1/me/chatgpt-plan/finish",
            post(chatgpt_plan_finish::<R, P>),
        )
        .route("/api/v1/usage", get(usage::<R, P>))
        .route(
            "/api/v1/teams",
            get(teams::<R, P>).post(create_team::<R, P>),
        )
        .route(
            "/api/v1/teams/{team}/members",
            get(list_members::<R, P>).post(add_member::<R, P>),
        )
        .route(
            "/api/v1/teams/{team}/quota",
            get(team_quota::<R, P>).put(set_team_quota::<R, P>),
        )
        .route("/api/v1/hosts", get(host_overview::<R, P>))
        .route("/api/v1/hosts/capacity", get(host_capacities::<R, P>))
        .route("/api/v1/teams/{team}/billing", get(team_billing::<R, P>))
        .route(
            "/api/v1/teams/{team}/gateway-budgets",
            get(gateway_budgets::<R, P>).put(set_gateway_budget::<R, P>),
        )
        .route(
            "/api/v1/teams/{team}/gateway-budgets/unpriced-baseline",
            post(baseline_unpriced_usage::<R, P>),
        )
        .route("/api/v1/billing", get(all_billing::<R, P>))
        .route("/api/v1/redaction", get(redaction_overview::<R, P>))
        .route(
            "/api/v1/redaction/profiles",
            post(create_redaction_profile::<R, P>),
        )
        .route(
            "/api/v1/redaction/profiles/{id}/{action}",
            post(change_redaction_profile::<R, P>),
        )
        .route("/api/v1/redaction/runs", post(start_redaction_run::<R, P>))
        .route("/api/v1/redaction/runs/{id}", get(redaction_run::<R, P>))
        .route(
            "/api/v1/redaction/runs/{id}/{action}",
            post(change_redaction_run::<R, P>),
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
            "/api/v1/teams/{team}/machines/{machine}/accounts",
            get(list_accounts::<R, P>),
        )
        .route(
            "/api/v1/teams/{team}/machines/{machine}/accounts/reprovision",
            post(reprovision_accounts::<R, P>),
        )
        .route(
            "/api/v1/me/sessions",
            get(my_sessions::<R, P>).delete(revoke_other_sessions::<R, P>),
        )
        .route("/api/v1/me/sessions/{id}", delete(revoke_session::<R, P>))
        .route("/api/v1/renders/{id}", get(show_render::<R, P>))
        .route("/api/v1/models", get(list_models::<R, P>))
        .route(
            "/api/v1/teams/{team}/machines/{machine}/providers",
            get(list_providers::<R, P>),
        )
        .route("/api/v1/me/notifications", get(my_notifications::<R, P>))
        .route(
            "/api/v1/me/notifications/read",
            post(read_notifications::<R, P>),
        )
        .route("/api/v1/me/certificates", get(my_certificates::<R, P>))
        .route(
            "/api/v1/me/warfare/keys",
            get(warfare_keys::<R, P>).post(register_warfare_key::<R, P>),
        )
        .route(
            "/api/v1/me/warfare/keys/{id}",
            delete(revoke_warfare_key::<R, P>),
        )
        .route(
            "/api/v1/me/notes",
            get(my_notes::<R, P>).post(add_my_note::<R, P>),
        )
        .route("/api/v1/me/notes/{id}", delete(remove_my_note::<R, P>))
        .route(
            "/api/v1/me/notes/proposals/{id}/{verb}",
            post(decide_my_note::<R, P>),
        )
        .route(
            "/api/v1/teams/{team}/notes/proposals/{id}/{verb}",
            post(decide_team_note::<R, P>),
        )
        .route(
            "/api/v1/teams/{team}/notes",
            get(team_notes::<R, P>).post(add_team_note::<R, P>),
        )
        .route(
            "/api/v1/teams/{team}/notes/{id}",
            delete(remove_team_note::<R, P>),
        )
        .route(
            "/api/v1/teams/{team}/approval-rules",
            get(team_approval_rules::<R, P>).post(add_approval_rule::<R, P>),
        )
        .route(
            "/api/v1/teams/{team}/approval-rules/{id}",
            delete(remove_approval_rule::<R, P>),
        )
        .route(
            "/api/v1/teams/{team}/skills",
            get(team_skills::<R, P>).post(add_skill_draft::<R, P>),
        )
        .route(
            "/api/v1/teams/{team}/skills/{id}/{verb}",
            post(move_skill::<R, P>),
        )
        .route("/api/v1/teams/{team}/repos", post(register_repo::<R, P>))
        .route(
            "/api/v1/teams/{team}/threads/{thread}/repo",
            post(associate_thread_repo::<R, P>),
        )
        .route(
            "/api/v1/teams/{team}/repos/{repo}/report",
            get(weekly_report::<R, P>),
        )
        .route(
            "/api/v1/teams/{team}/improvement/integrations/{integration}/keep-rate",
            post(observe_fleet_keep_rate::<R, P>),
        )
        .route("/api/v1/images", get(images::<R, P>))
        .route(
            "/api/v1/teams/{team}/templates",
            get(list_templates::<R, P>).post(create_template::<R, P>),
        )
        .route(
            "/api/v1/teams/{team}/templates/{template}",
            delete(retire_template::<R, P>),
        )
        .route(
            "/api/v1/teams/{team}/templates/{template}/hosts/{host}",
            put(add_template_host::<R, P>).delete(drop_template_host::<R, P>),
        )
        .route("/api/v1/teams/{team}/audit", get(audit::<R, P>))
        .route(
            "/api/v1/teams/{team}/machines",
            get(list_machines::<R, P>).post(create_machine::<R, P>),
        )
        .route("/api/v1/teams/{team}/usage", get(team_usage::<R, P>))
        .route(
            "/api/v1/teams/{team}/benchmarks",
            get(team_benchmarks::<R, P>),
        )
        .route(
            "/api/v1/teams/{team}/machines/{machine}",
            get(show_machine::<R, P>)
                .patch(configure_machine::<R, P>)
                .delete(delete_machine::<R, P>),
        )
        .route(
            "/api/v1/teams/{team}/machines/{machine}/launch-recovery",
            get(launch_recovery::<R, P>).post(retry_launch_recovery::<R, P>),
        )
        .route(
            "/api/v1/teams/{team}/machines/{machine}/owners",
            get(machine_owner_contacts::<R, P>),
        )
        .route(
            "/api/v1/teams/{team}/machines/{machine}/creation-recovery",
            get(creation_recovery::<R, P>),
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
            "/api/v1/teams/{team}/machines/{machine}/fence",
            post(fence::<R, P>),
        )
        .route(
            "/api/v1/teams/{team}/machines/{machine}/restore",
            post(restore::<R, P>),
        )
        .route(
            "/api/v1/teams/{team}/machines/{machine}/checkpoints",
            get(machine_checkpoints::<R, P>),
        )
        .route(
            "/api/v1/teams/{team}/machines/{machine}/checkpoints/{checkpoint}/restore-preview",
            get(restore_preview::<R, P>),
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
            "/api/v1/teams/{team}/machines/{machine}/terminal",
            get(terminal::<R, P>),
        )
        .route(
            "/api/v1/teams/{team}/machines/{machine}/previews",
            get(crate::preview_proxy::list::<R, P>),
        )
        .route(
            "/api/v1/teams/{team}/machines/{machine}/egress",
            get(machine_egress::<R, P>),
        )
        .route(
            "/api/v1/teams/{team}/machines/{machine}/egress/allow-requests",
            post(ask_to_allow::<R, P>),
        )
        .route("/api/v1/egress/allow-requests", get(allow_overview::<R, P>))
        .route(
            "/api/v1/egress/allow-requests/{id}",
            post(decide_allow::<R, P>),
        )
        .route(
            "/api/v1/egress/hosts/{host}/allowed/{name}",
            delete(remove_allowed::<R, P>),
        )
        .route(
            "/api/v1/teams/{team}/machines/{machine}/previews/{id}",
            delete(crate::preview_proxy::revoke::<R, P>),
        )
        .route("/preview/{token}", get(crate::preview_proxy::open::<R, P>))
        .route(
            "/api/v1/teams/{team}/machines/{machine}/routes",
            get(crate::preview_proxy::routes::<R, P>),
        )
        .route(
            "/api/v1/teams/{team}/machines/{machine}/routes/{id}",
            delete(crate::preview_proxy::revoke_route::<R, P>),
        )
        .route(
            "/api/v1/teams/{team}/machines/{machine}/routes/{id}/links",
            post(crate::preview_proxy::mint_route_link::<R, P>),
        )
        .route("/mcp", post(crate::mcp::post::<R, P>).get(crate::mcp::get))
        .route(
            "/api/webhooks/github-comments",
            post(github_comment_delivery::<R, P>)
                .layer(axum::extract::DefaultBodyLimit::max(256 * 1024)),
        )
        .route("/api/v1/teams/{team}/ci/jobs", get(ci_jobs::<R, P>))
        .route(
            "/api/v1/teams/{team}/machines/{machine}/routers",
            post(create_router::<R, P>),
        )
        .route(
            "/api/internal/tls/ask",
            get(crate::preview_proxy::tls_ask::<R, P>),
        )
        .route(
            "/api/v1/teams/{team}/machines/{machine}/durable",
            get(list_durable::<R, P>).post(record_durable::<R, P>),
        )
        .route(
            "/api/v1/teams/{team}/machines/{machine}/durable/{id}",
            delete(remove_durable::<R, P>),
        )
        .route(
            "/api/v1/teams/{team}/machines/{machine}/durable/{id}/check",
            post(check_durable::<R, P>),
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
        .route("/api/v1/threads/{id}/commands", post(post_command::<R, P>))
        .route("/api/v1/threads/{id}/cancel", post(cancel_thread::<R, P>))
        .route(
            "/api/v1/threads/{id}/configuration/reload",
            post(reload_configuration::<R, P>),
        )
        .route(
            "/api/v1/threads/{id}/successor",
            post(create_successor::<R, P>),
        )
        .route("/api/v1/threads/{id}/revert", post(revert_thread::<R, P>))
        .route("/api/v1/threads/{id}/events", get(thread_events::<R, P>))
        .route("/api/v1/threads/{id}/desktop", get(desktop_view::<R, P>))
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
            "/api/v1/decision-links/{token}",
            get(show_decision_link::<R, P>),
        )
        .route(
            "/api/v1/decision-links/{token}/approve",
            post(approve_decision_link::<R, P>),
        )
        .route(
            "/api/v1/threads/{id}/tool-calls/{call}/deny",
            post(deny_tool::<R, P>),
        )
        .route(
            "/api/v1/threads/{id}/tool-calls/{call}/answer",
            post(answer_tool::<R, P>),
        )
        .route(
            "/api/v1/threads/{id}/provider-permissions",
            get(provider_permissions::<R, P>),
        )
        .route(
            "/api/v1/threads/{id}/provider-permissions/{permission}/approve",
            post(approve_provider_permission::<R, P>),
        )
        .route(
            "/api/v1/threads/{id}/provider-permissions/{permission}/deny",
            post(deny_provider_permission::<R, P>),
        )
        .route(
            "/api/v1/teams/{team}/machines/{machine}/ahp",
            get(ahp_socket::<R, P>),
        )
        .route(
            "/api/v1/teams/{team}/machines/{machine}/tasks",
            get(list_tasks::<R, P>).post(add_task::<R, P>),
        )
        .route(
            "/api/v1/teams/{team}/machines/{machine}/tasks/{id}",
            get(show_task::<R, P>),
        )
        .route(
            "/api/v1/teams/{team}/machines/{machine}/tasks/{id}/evidence",
            post(link_task_evidence::<R, P>),
        )
        .route(
            "/api/v1/teams/{team}/machines/{machine}/tasks/{id}/release",
            post(release_task::<R, P>),
        )
        .route(
            "/api/v1/teams/{team}/machines/{machine}/tasks/{id}/close",
            post(close_task::<R, P>),
        )
        .route(
            "/api/v1/teams/{team}/machines/{machine}/tasks/{id}/start",
            post(start_task::<R, P>),
        )
        .route("/api/v1/teams/{team}/tasks", get(team_tasks::<R, P>))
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
            "/api/v1/teams/{team}/machines/{machine}/worktrees/{id}/land",
            post(land_worktree::<R, P>),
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
            "/api/v1/teams/{team}/machines/{machine}/loops",
            get(list_loops::<R, P>).post(start_loop::<R, P>),
        )
        .route(
            "/api/v1/teams/{team}/machines/{machine}/loops/{id}",
            get(show_loop::<R, P>),
        )
        .route(
            "/api/v1/teams/{team}/machines/{machine}/loops/{id}/{verb}",
            post(move_loop::<R, P>),
        )
        .route(
            "/api/v1/teams/{team}/machines/{machine}/boards",
            get(list_boards::<R, P>).post(create_board::<R, P>),
        )
        .route(
            "/api/v1/teams/{team}/machines/{machine}/boards/{id}",
            get(show_board::<R, P>),
        )
        .route(
            "/api/v1/teams/{team}/machines/{machine}/boards/{id}/posts",
            post(post_to_board::<R, P>),
        )
        .route(
            "/api/v1/teams/{team}/machines/{machine}/goal-runs",
            get(list_goal_runs::<R, P>).post(start_goal_run::<R, P>),
        )
        .route(
            "/api/v1/teams/{team}/machines/{machine}/goal-runs/{id}",
            get(show_goal_run::<R, P>),
        )
        .route(
            "/api/v1/teams/{team}/machines/{machine}/goal-runs/{id}/goals",
            post(propose_goal::<R, P>),
        )
        .route(
            "/api/v1/teams/{team}/machines/{machine}/goal-runs/{id}/goals/{seq}/{verb}",
            post(decide_goal::<R, P>),
        )
        .route(
            "/api/v1/teams/{team}/machines/{machine}/goal-runs/{id}/{verb}",
            post(move_goal_run::<R, P>),
        )
        .route(
            "/api/v1/teams/{team}/evals",
            get(list_eval_suites::<R, P>).post(create_eval_suite::<R, P>),
        )
        .route(
            "/api/v1/teams/{team}/evaluation-grants",
            get(list_evaluation_grants::<R, P>).post(issue_evaluation_grant::<R, P>),
        )
        .route(
            "/api/v1/teams/{team}/evaluation-grants/{id}/revoke",
            post(revoke_evaluation_grant::<R, P>),
        )
        .route(
            "/api/v1/teams/{team}/evals/{suite}/cases",
            get(list_eval_cases::<R, P>).post(add_eval_case::<R, P>),
        )
        .route(
            "/api/v1/teams/{team}/evals/{suite}/cases/{name}",
            delete(remove_eval_case::<R, P>),
        )
        .route(
            "/api/v1/teams/{team}/evals/{suite}/runs",
            post(start_eval_run::<R, P>),
        )
        .route(
            "/api/v1/teams/{team}/evals/{suite}/runs/{run}",
            get(show_eval_run::<R, P>),
        )
        .route(
            "/api/v1/teams/{team}/evals/{suite}/verdict",
            get(eval_verdict::<R, P>),
        )
        .route(
            "/api/v1/teams/{team}/evals/{suite}/recheck",
            post(recheck_evals::<R, P>),
        )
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
        // Preview hosts are served before any console route or check, and
        // never reach them (preview_proxy.rs).
        .layer(middleware::from_fn_with_state(
            app.clone(),
            crate::preview_proxy::dispatch::<R, P>,
        ))
        // Outermost, so refused requests have their span too.
        .layer(middleware::from_fn(crate::otel::http_span))
        .with_state(app)
}

async fn github_issue_delivery<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiResult<StatusCode> {
    let header = |name: &str| {
        headers
            .get(name)
            .and_then(|value| value.to_str().ok())
            .unwrap_or("")
    };
    let delivery = uuid::Uuid::parse_str(header("x-github-delivery"))
        .map_err(|_| ApiError::Service(Error::Invalid("invalid GitHub delivery ID".into())))?;
    app.threads
        .github_issue_delivery(
            &app.control,
            delivery,
            header("x-github-event"),
            header("x-hub-signature-256"),
            &body,
        )
        .await?;
    Ok(StatusCode::ACCEPTED)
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

pub(crate) fn session_cookie(headers: &HeaderMap) -> Option<String> {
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

/// Reject ambiguous duplicate bindings rather than picking one cookie's scope.
fn login_state_cookie(headers: &HeaderMap) -> Option<String> {
    let mut bindings = headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(';'))
        .filter_map(|pair| pair.trim().split_once('='))
        .filter(|(name, _)| *name == LOGIN_STATE_COOKIE);
    let (_, value) = bindings.next()?;
    if value.is_empty() || bindings.next().is_some() {
        return None;
    }
    Some(value.to_owned())
}

/// The caller's session token and the kind it must be.
fn credential(headers: &HeaderMap) -> Option<(String, SessionKind)> {
    match bearer(headers) {
        Some(token) => Some((token.to_string(), SessionKind::Cli)),
        None => session_cookie(headers).map(|t| (t, SessionKind::Web)),
    }
}

pub(crate) fn bearer(headers: &HeaderMap) -> Option<&str> {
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
    let browser_state = login_state_cookie(&headers);
    match app
        .auth
        .finish_login(&state, &code, agent, browser_state.as_deref())
        .await
    {
        Ok(Finished::Cli { redirect }) => Redirect::to(&redirect).into_response(),
        Ok(Finished::Web { session, return_to }) => {
            let cookie =
                session_cookie_header(&app.web, &session.token, app.auth.session_seconds());
            let mut response =
                ([(header::SET_COOKIE, cookie)], Redirect::to(&return_to)).into_response();
            response.headers_mut().append(
                header::SET_COOKIE,
                login_state_cookie_header(&app.web, "", 0)
                    .parse()
                    .expect("valid login cookie header"),
            );
            response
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
) -> ApiResult<Response> {
    let (url, state) = app
        .auth
        .start_web_login(q.return_to.as_deref().unwrap_or("/"))
        .await?;
    let cookie =
        login_state_cookie_header(&app.web, &state, i64::from(crate::auth::LOGIN_MINUTES) * 60);
    Ok(([(header::SET_COOKIE, cookie)], Redirect::to(&url)).into_response())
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

fn login_state_cookie_header(web: &Web, state: &str, max_age: i64) -> String {
    format!(
        "{LOGIN_STATE_COOKIE}={state}; Path=/auth/callback; HttpOnly; SameSite=Lax; Max-Age={max_age}{}",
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
    app.web.console.serve(path).await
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
    // The account name this person has on every machine (K-D1 B).
    let login = app.control.my_login(&me.principal()).await?;
    Ok(Json(json!({ "user": me, "teams": teams, "login": login })))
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
    let scope = EmailScope::Members { team: &team };
    let user = app
        .control
        .user_by_email_for(&who, scope, &req.email)
        .await?;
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

/// What each machine the caller may see uses now (live usage).
async fn team_usage<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Path(team): Path<String>,
) -> ApiResult<Json<Value>> {
    let who = principal(&app, &headers).await?;
    Ok(Json(json!(app.control.team_usage(&who, &team).await?)))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct BenchmarksQuery {
    #[serde(default)]
    days: Option<u32>,
}

/// Aggregate tool and model latency and outcomes for a team's own fleet.
async fn team_benchmarks<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Path(team): Path<String>,
    Query(query): Query<BenchmarksQuery>,
) -> ApiResult<Json<Value>> {
    let who = principal(&app, &headers).await?;
    let days = query.days.unwrap_or(7);
    Ok(Json(app.control.benchmarks(&who, &team, days).await?))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CreateMachine {
    name: String,
    /// A public base image, by name; or else
    #[serde(default)]
    image: Option<String>,
    /// one of the team's templates, by name.
    #[serde(default)]
    template: Option<String>,
    #[serde(default = "default_vcpus")]
    vcpus: u8,
    #[serde(default = "default_mem")]
    mem_mib: u32,
    #[serde(default)]
    disk_gib: Option<u32>,
    /// Only hosts in this region.
    #[serde(default)]
    region: Option<String>,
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
    let mut spec = NewMachine {
        name: req.name,
        image: String::new(),
        vcpus: req.vcpus,
        mem_mib: req.mem_mib,
        disk_gib: req.disk_gib,
        region: req.region,
    };
    let machine = match (req.image, req.template) {
        (Some(image), None) => {
            spec.image = image;
            app.control.create_machine(&who, &team, &spec).await?
        }
        (None, Some(template)) => {
            app.control
                .create_machine_from_template(&who, &team, &template, &spec)
                .await?
        }
        _ => return Err(Error::Invalid("send one of image and template".into()).into()),
    };
    Ok((StatusCode::CREATED, Json(json!(machine))))
}

async fn list_templates<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Path(team): Path<String>,
) -> ApiResult<Json<Value>> {
    let who = principal(&app, &headers).await?;
    Ok(Json(json!(app.control.list_templates(&who, &team).await?)))
}

/// A host's materialized artifact, given to a team as a template.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CreateTemplate {
    name: String,
    host: String,
    artifact: String,
}

async fn create_template<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Path(team): Path<String>,
    Json(req): Json<CreateTemplate>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    let who = principal(&app, &headers).await?;
    let template = app
        .control
        .create_template(&who, &team, &req.name, &req.host, &req.artifact)
        .await?;
    Ok((StatusCode::CREATED, Json(template)))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TemplateArtifact {
    artifact: String,
}

async fn retire_template<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Path((team, template)): Path<(String, String)>,
) -> ApiResult<StatusCode> {
    let who = principal(&app, &headers).await?;
    app.control.retire_template(&who, &team, &template).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn drop_template_host<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Path((team, template, host)): Path<(String, String, String)>,
) -> ApiResult<Json<Value>> {
    let who = principal(&app, &headers).await?;
    Ok(Json(
        app.control
            .drop_template_host(&who, &team, &template, &host)
            .await?,
    ))
}

async fn add_template_host<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Path((team, template, host)): Path<(String, String, String)>,
    Json(req): Json<TemplateArtifact>,
) -> ApiResult<Json<Value>> {
    let who = principal(&app, &headers).await?;
    Ok(Json(
        app.control
            .add_template_host(&who, &team, &template, &host, &req.artifact)
            .await?,
    ))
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

async fn launch_recovery<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Path((team, machine)): Path<(String, String)>,
) -> ApiResult<Json<Value>> {
    let who = principal(&app, &headers).await?;
    Ok(Json(
        app.control.launch_recovery(&who, &team, &machine).await?,
    ))
}

async fn retry_launch_recovery<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Path((team, machine)): Path<(String, String)>,
) -> ApiResult<Json<crate::registry::Machine>> {
    let who = principal(&app, &headers).await?;
    Ok(Json(
        app.control
            .retry_launch_recovery(&who, &team, &machine)
            .await?,
    ))
}

async fn machine_owner_contacts<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Path((team, machine)): Path<(String, String)>,
) -> ApiResult<Json<Vec<Value>>> {
    let who = principal(&app, &headers).await?;
    Ok(Json(
        app.control
            .machine_owner_contacts(&who, &team, &machine)
            .await?,
    ))
}

async fn creation_recovery<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Path((team, machine)): Path<(String, String)>,
) -> ApiResult<Json<Value>> {
    let who = principal(&app, &headers).await?;
    Ok(Json(
        app.control.creation_recovery(&who, &team, &machine).await?,
    ))
}

/// Machines as JSON, each with the caller's grant as `my_role` and whether
/// they may grant roles on it as `can_share` (a machine owner, or an admin of
/// its team, who may hold no role at all).
async fn with_roles<R: HostRpc, P: IdentityProvider>(
    app: &App<R, P>,
    who: &Principal,
    machines: Vec<crate::registry::Machine>,
) -> ApiResult<Vec<Value>> {
    let roles = app.control.my_roles(who, &machines).await?;
    let admin_of = app.control.admin_teams(who, &machines).await?;
    Ok(machines
        .into_iter()
        .map(|m| {
            let role = roles.get(&m.id).copied();
            let can_share = admin_of.contains(&m.team_id) || role == Some(MachineRole::Owner);
            let mut v = json!(m);
            v["my_role"] = json!(role.map(crate::registry::machine_role_str));
            v["can_share"] = json!(can_share);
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

/// Stop the machine and retire its unresolved provider sessions
/// (docs/plans/session-restore.md).
async fn fence<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Path((team, machine)): Path<(String, String)>,
) -> ApiResult<Json<Value>> {
    let who = principal(&app, &headers).await?;
    Ok(Json(json!(
        app.threads
            .fence_machine(&app.control, &who, &team, &machine)
            .await?
    )))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RestoreBody {
    checkpoint: uuid::Uuid,
}

/// The machine's published checkpoints, newest first
/// (docs/plans/undoable-restore.md).
async fn machine_checkpoints<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Path((team, machine)): Path<(String, String)>,
) -> ApiResult<Json<Value>> {
    let who = principal(&app, &headers).await?;
    Ok(Json(json!(
        app.threads
            .machine_checkpoints(&app.control, &who, &team, &machine)
            .await?
    )))
}

/// What restoring the machine to a checkpoint would not undo.
#[derive(Deserialize)]
struct EgressQuery {
    /// Everything, DNS lookups included, rather than refusals only.
    #[serde(default)]
    all: bool,
    #[serde(default)]
    limit: Option<i64>,
}

/// `GET /api/v1/teams/{team}/machines/{machine}/egress`: a machine's recent
/// outbound requests, refusals only unless `?all=true`.
async fn machine_egress<R: HostRpc + 'static, P: IdentityProvider + 'static>(
    State(app): State<Arc<App<R, P>>>,
    headers: HeaderMap,
    Path((team, machine)): Path<(String, String)>,
    Query(q): Query<EgressQuery>,
) -> std::result::Result<Response, ApiError> {
    let who = principal(&app, &headers).await?;
    let (record, _, _) = app
        .control
        .machine_for(&who, &team, &machine, Action::ViewMachine)
        .await?;
    let limit = q.limit.unwrap_or(100).clamp(1, 500);
    let client = app.control.pool.get().await.map_err(Error::from)?;
    let rows = crate::service::egress::recent_outbound(&*client, record.id, !q.all, limit).await?;
    let asks = crate::service::egress::allow_states(&*client, record.id, record.host_id).await?;
    Ok(Json(crate::service::egress::outbound_body(&rows, &asks)).into_response())
}

#[derive(Deserialize)]
struct AskToAllow {
    name: String,
}

/// `POST .../machines/{machine}/egress/allow-requests`: ask for a name this
/// machine was refused.
async fn ask_to_allow<R: HostRpc + 'static, P: IdentityProvider + 'static>(
    State(app): State<Arc<App<R, P>>>,
    headers: HeaderMap,
    Path((team, machine)): Path<(String, String)>,
    Json(body): Json<AskToAllow>,
) -> std::result::Result<Response, ApiError> {
    let who = principal(&app, &headers).await?;
    let asked = app
        .control
        .ask_to_allow(&who, &team, &machine, &body.name)
        .await?;
    Ok((StatusCode::CREATED, Json(json!(asked))).into_response())
}

/// `GET /api/v1/egress/allow-requests`: open questions and allowed names.
async fn allow_overview<R: HostRpc + 'static, P: IdentityProvider + 'static>(
    State(app): State<Arc<App<R, P>>>,
    headers: HeaderMap,
) -> std::result::Result<Response, ApiError> {
    let who = principal(&app, &headers).await?;
    Ok(Json(json!(app.control.allow_overview(&who).await?)).into_response())
}

#[derive(Deserialize)]
struct DecideAllow {
    allow: bool,
}

/// `POST /api/v1/egress/allow-requests/{id}`: an instance admin's answer.
async fn decide_allow<R: HostRpc + 'static, P: IdentityProvider + 'static>(
    State(app): State<Arc<App<R, P>>>,
    headers: HeaderMap,
    Path(id): Path<uuid::Uuid>,
    Json(body): Json<DecideAllow>,
) -> std::result::Result<Response, ApiError> {
    let who = principal(&app, &headers).await?;
    Ok(Json(json!(app.control.decide_allow(&who, id, body.allow).await?)).into_response())
}

/// `DELETE /api/v1/egress/hosts/{host}/allowed/{name}`: take a name back.
async fn remove_allowed<R: HostRpc + 'static, P: IdentityProvider + 'static>(
    State(app): State<Arc<App<R, P>>>,
    headers: HeaderMap,
    Path((host, name)): Path<(uuid::Uuid, String)>,
) -> std::result::Result<Response, ApiError> {
    let who = principal(&app, &headers).await?;
    Ok(Json(json!(app.control.remove_allowed(&who, host, &name).await?)).into_response())
}

async fn restore_preview<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Path((team, machine, checkpoint)): Path<(String, String, uuid::Uuid)>,
) -> ApiResult<Json<Value>> {
    let who = principal(&app, &headers).await?;
    Ok(Json(json!(
        app.threads
            .restore_preview(&app.control, &who, &team, &machine, checkpoint)
            .await?
    )))
}

/// Fence the machine, then swap its disk for a clone of a published
/// checkpoint, keeping the replaced disk.
async fn restore<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Path((team, machine)): Path<(String, String)>,
    Json(req): Json<RestoreBody>,
) -> ApiResult<Json<Value>> {
    let who = principal(&app, &headers).await?;
    Ok(Json(json!(
        app.threads
            .restore_machine(&app.control, &who, &team, &machine, req.checkpoint)
            .await?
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
    let scope = EmailScope::Share {
        team: &team,
        machine: &machine,
    };
    let user = app.control.user_by_email_for(&who, scope, &email).await?;
    app.control
        .grant(&who, &team, &machine, user, req.role)
        .await
        .map_err(in_console(&app, format!("/machines/{team}/{machine}")))?;
    Ok(StatusCode::NO_CONTENT)
}

async fn revoke<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Path((team, machine, email)): Path<(String, String, String)>,
) -> ApiResult<StatusCode> {
    let who = principal(&app, &headers).await?;
    let scope = EmailScope::Share {
        team: &team,
        machine: &machine,
    };
    let user = app.control.user_by_email_for(&who, scope, &email).await?;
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
async fn tunnel<R: HostRpc + 'static, P: IdentityProvider + 'static>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Path((team, machine)): Path<(String, String)>,
    ws: WebSocketUpgrade,
) -> ApiResult<Response> {
    let who = principal(&app, &headers).await?;
    let (record, _, _) = app
        .control
        .machine_for(&who, &team, &machine, Action::Ssh)
        .await?;
    let ids = (record.team_id, record.id);
    let ticket = app.control.open_tunnel(&who, &team, &machine).await?;
    let addr = ticket.guest_addr;
    let tcp = tokio::time::timeout(std::time::Duration::from_secs(15), TcpStream::connect(addr))
        .await
        .map_err(|_| Error::Host(format!("{addr} did not answer")))?
        .map_err(|e| Error::Host(format!("{addr}: {e}")))?;
    crate::without_delay(&tcp);
    // Waking and dialing may have awaited another service; the upgrade itself
    // still needs a live session and current machine authority.
    let who = principal(&app, &headers).await?;
    app.control
        .require_on(&who, Action::Ssh, ids.0, ids.1)
        .await?;
    Ok(ws.on_upgrade(move |socket| async move {
        splice(app, headers, ids, socket, tcp).await;
        ticket.close().await;
    }))
}

/// pi-durable references on a machine, with its thread worktrees.
async fn list_durable<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Path((team, machine)): Path<(String, String)>,
) -> ApiResult<Json<Value>> {
    let who = principal(&app, &headers).await?;
    Ok(Json(
        crate::durable::list(&app.control, &who, &team, &machine).await?,
    ))
}

async fn record_durable<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Path((team, machine)): Path<(String, String)>,
    Json(new): Json<crate::durable::NewRef>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    let who = principal(&app, &headers).await?;
    let made = crate::durable::record(&app.control, &who, &team, &machine, &new).await?;
    Ok((StatusCode::CREATED, Json(made)))
}

async fn check_durable<R: HostRpc + 'static, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Path((team, machine, id)): Path<(String, String, uuid::Uuid)>,
) -> ApiResult<Json<Value>> {
    let who = principal(&app, &headers).await?;
    Ok(Json(
        crate::durable::check(&app.control, &app.threads, &who, &team, &machine, id).await?,
    ))
}

async fn remove_durable<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Path((team, machine, id)): Path<(String, String, uuid::Uuid)>,
) -> ApiResult<StatusCode> {
    let who = principal(&app, &headers).await?;
    crate::durable::remove(&app.control, &who, &team, &machine, id).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
struct TerminalSize {
    #[serde(default = "default_cols")]
    cols: u16,
    #[serde(default = "default_rows")]
    rows: u16,
}

fn default_cols() -> u16 {
    80
}

fn default_rows() -> u16 {
    24
}

/// What a browser sends as text frames; keystrokes come as binary frames.
#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
enum TerminalControl {
    Resize { cols: u16, rows: u16 },
}

/// Terminals open in this process ([`crate::terminal::MAX_SESSIONS`]).
static TERMINALS: tokio::sync::Semaphore =
    tokio::sync::Semaphore::const_new(crate::terminal::MAX_SESSIONS);

/// A login shell on the machine, as the caller, over a WebSocket (the
/// browser terminal). Needs what `hearth ssh` needs; wakes the machine and
/// keeps it from idling like a tunnel. Binary frames carry the terminal's
/// bytes both ways; a text frame `{"type":"resize","cols":..,"rows":..}`
/// resizes it. It ends when access is lost, within a second.
async fn terminal<R: HostRpc + 'static, P: IdentityProvider + 'static>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Path((team, machine)): Path<(String, String)>,
    Query(size): Query<TerminalSize>,
    ws: WebSocketUpgrade,
) -> ApiResult<Response> {
    let who = principal(&app, &headers).await?;
    let (record, _, _) = app
        .control
        .machine_for(&who, &team, &machine, Action::Ssh)
        .await?;
    let ids = (record.team_id, record.id);
    let permit = TERMINALS
        .try_acquire()
        .map_err(|_| Error::Conflict("too many terminals are open; try again shortly".into()))?;
    let ticket = app.control.open_tunnel(&who, &team, &machine).await?;
    let key = crate::terminal::SessionKey::generate().await?;
    let session_id = uuid::Uuid::new_v4();
    let issued = app
        .control
        .issue_terminal_certificate(&who, &team, &machine, &key.public_key, session_id)
        .await?;
    let target = app.threads.login_target(
        ticket.guest_addr,
        &issued.login,
        issued.host_key.as_deref().unwrap_or_default(),
    );
    let (cols, rows) = crate::terminal::clamp_size(size.cols, size.rows);
    let session =
        crate::terminal::Session::spawn(&target, key, &issued.certificate, cols, rows).await?;
    // Waking and signing awaited other services; the upgrade itself still
    // needs a live session and current machine authority.
    let who = principal(&app, &headers).await?;
    app.control
        .require_on(&who, Action::Ssh, ids.0, ids.1)
        .await?;
    Ok(ws.on_upgrade(move |socket| async move {
        relay_terminal(app, headers, ids, socket, session).await;
        ticket.close().await;
        drop(permit);
    }))
}

async fn relay_terminal<R: HostRpc, P: IdentityProvider>(
    app: Arc<App<R, P>>,
    headers: HeaderMap,
    ids: (uuid::Uuid, uuid::Uuid),
    socket: WebSocket,
    session: crate::terminal::Session,
) {
    let (mut ws_tx, mut ws_rx) = socket.split();
    let pty = &session.pty;
    let to_shell = async {
        while let Some(Ok(message)) = ws_rx.next().await {
            match message {
                Message::Binary(bytes) => {
                    if !tunnel_authorized(&app, &headers, ids).await {
                        break;
                    }
                    if pty.write_all(&bytes).await.is_err() {
                        break;
                    }
                }
                Message::Text(text) => {
                    if let Ok(TerminalControl::Resize { cols, rows }) =
                        serde_json::from_str(text.as_str())
                    {
                        let _ = pty.resize(cols, rows);
                    }
                }
                Message::Close(_) => break,
                _ => {}
            }
        }
    };
    let to_browser = async {
        while let Some(chunk) = pty.read().await {
            if !tunnel_authorized(&app, &headers, ids).await {
                break;
            }
            if ws_tx
                .send(Message::Binary(Bytes::from(chunk)))
                .await
                .is_err()
            {
                break;
            }
        }
        let _ = ws_tx.send(Message::Close(None)).await;
    };
    let authority = async {
        loop {
            tokio::time::sleep(std::time::Duration::from_secs(1)).await;
            if !tunnel_authorized(&app, &headers, ids).await {
                break;
            }
        }
    };
    tokio::select! {
        _ = to_shell => {}
        _ = to_browser => {}
        _ = authority => {}
    }
    session.close().await;
}

/// At most this many desktop views at once across the control plane.
static DESKTOP_VIEWS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(16);

/// A live, view-only picture of a thread's machine desktop
/// (docs/plans/in-machine-desktop.md, phase 3): the browser speaks VNC over
/// this WebSocket; the relay runs the desktop driver's `vnc` command on the
/// machine as the thread's starter, whose desktop it is, and passes on only
/// what [`crate::desktop_view::ViewOnly`] allows.
async fn desktop_view<R: HostRpc + 'static, P: IdentityProvider + 'static>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Path(id): Path<uuid::Uuid>,
    ws: WebSocketUpgrade,
) -> ApiResult<Response> {
    let who = principal(&app, &headers).await?;
    let (thread, driver) = app.threads.desktop_view(&app.control, &who, id).await?;
    let permit = DESKTOP_VIEWS.try_acquire().map_err(|_| {
        Error::Conflict("too many desktop views are open; try again shortly".into())
    })?;
    let machine = thread.machine.clone().unwrap_or_default();
    let starter = app.auth.user_principal(thread.started_by).await?;
    let ticket = app
        .control
        .open_tunnel(&starter, &thread.team, &machine)
        .await?;
    let key = crate::terminal::SessionKey::generate().await?;
    let issued = app
        .control
        .issue_noted_certificate(
            &starter,
            &thread.team,
            &machine,
            &key.public_key,
            &format!("desktop-view={id}"),
        )
        .await?;
    let target = app.threads.login_target(
        ticket.guest_addr,
        &issued.login,
        issued.host_key.as_deref().unwrap_or_default(),
    );
    let forward = crate::terminal::exec(
        &target,
        key,
        &issued.certificate,
        &format!("exec {driver} vnc"),
    )?;
    // Waking and signing may have awaited other services: the upgrade still
    // needs a live session and the right to view.
    let who = principal(&app, &headers).await?;
    app.threads.desktop_view(&app.control, &who, id).await?;
    Ok(ws.on_upgrade(move |socket| async move {
        let _permit = permit;
        desktop_relay(app, headers, id, socket, forward).await;
        ticket.close().await;
    }))
}

async fn desktop_view_allowed<R: HostRpc, P: IdentityProvider>(
    app: &App<R, P>,
    headers: &HeaderMap,
    id: uuid::Uuid,
) -> bool {
    let Ok(who) = principal(app, headers).await else {
        return false;
    };
    app.threads
        .desktop_view(&app.control, &who, id)
        .await
        .is_ok()
}

async fn desktop_relay<R: HostRpc, P: IdentityProvider>(
    app: Arc<App<R, P>>,
    headers: HeaderMap,
    id: uuid::Uuid,
    socket: WebSocket,
    forward: crate::terminal::Forward,
) {
    let crate::terminal::Forward { stream, process } = forward;
    let (mut from_desktop, mut to_desktop) = tokio::io::split(stream);
    let (mut ws_tx, mut ws_rx) = socket.split();
    let mut view = crate::desktop_view::ViewOnly::default();
    let to_machine = async {
        while let Some(Ok(message)) = ws_rx.next().await {
            match message {
                Message::Binary(bytes) => match view.feed(&bytes) {
                    Ok(allowed) => {
                        if !allowed.is_empty() && to_desktop.write_all(&allowed).await.is_err() {
                            break;
                        }
                    }
                    Err(_) => break,
                },
                Message::Close(_) => break,
                _ => {}
            }
        }
        let _ = to_desktop.shutdown().await;
    };
    let to_client = async {
        let mut buf = vec![0u8; 64 * 1024];
        let mut seen = false;
        loop {
            match from_desktop.read(&mut buf).await {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    seen = true;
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
        let reason = if seen {
            "the desktop closed"
        } else {
            "no desktop is running on the machine"
        };
        let _ = ws_tx
            .send(Message::Close(Some(axum::extract::ws::CloseFrame {
                code: if seen { 1000 } else { 4004 },
                reason: reason.into(),
            })))
            .await;
    };
    let authority = async {
        loop {
            tokio::time::sleep(std::time::Duration::from_secs(1)).await;
            if !desktop_view_allowed(&app, &headers, id).await {
                break;
            }
        }
    };
    tokio::select! {
        _ = to_machine => {}
        _ = to_client => {}
        _ = authority => {}
    }
    process.close().await;
}

async fn tunnel_authorized<R: HostRpc, P: IdentityProvider>(
    app: &App<R, P>,
    headers: &HeaderMap,
    ids: (uuid::Uuid, uuid::Uuid),
) -> bool {
    let Ok(who) = principal(app, headers).await else {
        return false;
    };
    app.control
        .require_on(&who, Action::Ssh, ids.0, ids.1)
        .await
        .is_ok()
}

async fn splice<R: HostRpc, P: IdentityProvider>(
    app: Arc<App<R, P>>,
    headers: HeaderMap,
    ids: (uuid::Uuid, uuid::Uuid),
    socket: WebSocket,
    tcp: TcpStream,
) {
    let (mut ws_tx, mut ws_rx) = socket.split();
    let (mut tcp_rx, mut tcp_tx) = tcp.into_split();
    let to_machine = async {
        while let Some(Ok(message)) = ws_rx.next().await {
            match message {
                Message::Binary(bytes) => {
                    if !tunnel_authorized(&app, &headers, ids).await {
                        break;
                    }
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
                    if !tunnel_authorized(&app, &headers, ids).await {
                        break;
                    }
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
    // This guard remains runnable even when either direction is blocked on I/O.
    let authority = async {
        loop {
            tokio::time::sleep(std::time::Duration::from_secs(1)).await;
            if !tunnel_authorized(&app, &headers, ids).await {
                break;
            }
        }
    };
    tokio::select! {
        _ = to_machine => {}
        _ = to_client => {}
        _ = authority => {}
    }
}

async fn team_quota<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Path(team): Path<String>,
) -> ApiResult<Json<Value>> {
    let who = principal(&app, &headers).await?;
    Ok(Json(app.control.team_quota(&who, &team).await?))
}

/// The whole quota: every limit left out is no limit.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SetQuota {
    #[serde(default)]
    max_machines: Option<i64>,
    #[serde(default)]
    max_vcpus: Option<i64>,
    #[serde(default)]
    max_mem_mib: Option<i64>,
    #[serde(default)]
    max_disk_gib: Option<i64>,
}

async fn set_team_quota<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Path(team): Path<String>,
    Json(req): Json<SetQuota>,
) -> ApiResult<Json<Value>> {
    let who = principal(&app, &headers).await?;
    let quota = crate::placement::Quota {
        max_machines: req.max_machines,
        max_vcpus: req.max_vcpus,
        max_mem_mib: req.max_mem_mib,
        max_disk_gib: req.max_disk_gib,
    };
    Ok(Json(app.control.set_team_quota(&who, &team, quota).await?))
}

#[derive(Deserialize)]
struct MonthQuery {
    month: Option<String>,
}

/// `?month=YYYY-MM`, or the current UTC month.
fn month_of(q: &MonthQuery) -> crate::Result<crate::billing::Month> {
    match &q.month {
        Some(m) => m.parse(),
        None => jiff::Timestamp::now().strftime("%Y-%m").to_string().parse(),
    }
}

async fn team_billing<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Path(team): Path<String>,
    Query(q): Query<MonthQuery>,
) -> ApiResult<Json<Value>> {
    let who = principal(&app, &headers).await?;
    let month = month_of(&q)?;
    Ok(Json(app.control.team_statement(&who, &team, month).await?))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SetGatewayBudget {
    person_id: Option<uuid::Uuid>,
    limit_micros: i64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ChatgptPlanStart {
    redirect_uri: String,
}

async fn chatgpt_plan_status<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
) -> ApiResult<Json<Value>> {
    let who = principal(&app, &headers).await?;
    Ok(Json(app.threads.chatgpt_plan_status(&who)?))
}

async fn chatgpt_plan_disconnect<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
) -> ApiResult<Json<Value>> {
    let who = principal(&app, &headers).await?;
    let revoked = app.threads.chatgpt_plan_disconnect(&who).await?;
    Ok(Json(
        json!({"connected": false, "remote_revocation_confirmed": revoked}),
    ))
}

async fn chatgpt_plan_start<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Json(req): Json<ChatgptPlanStart>,
) -> ApiResult<Json<Value>> {
    let who = principal(&app, &headers).await?;
    let (attempt, url) = app.threads.chatgpt_plan_start(&who, &req.redirect_uri)?;
    Ok(Json(json!({"attempt": attempt, "authorize_url": url})))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ChatgptPlanFinish {
    attempt: uuid::Uuid,
    callback: String,
}

async fn chatgpt_plan_finish<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Json(req): Json<ChatgptPlanFinish>,
) -> ApiResult<Json<Value>> {
    let who = principal(&app, &headers).await?;
    app.threads
        .chatgpt_plan_finish(&who, req.attempt, &req.callback)
        .await?;
    Ok(Json(json!({"connected": true})))
}

async fn set_gateway_budget<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Path(team): Path<String>,
    Json(req): Json<SetGatewayBudget>,
) -> ApiResult<Json<Value>> {
    let who = principal(&app, &headers).await?;
    let client = app.control.pool.get().await.map_err(Error::from)?;
    let team = crate::registry::team_by_slug(&*client, &team)
        .await?
        .ok_or_else(|| Error::NotFound("team not found".into()))?;
    drop(client);
    crate::gateway_accounting::GatewayAccounting::new(
        app.control.pool.clone(),
        "gateway-budget-api",
    )?
    .set_limit(&who, team.id, req.person_id, req.limit_micros)
    .await?;
    Ok(Json(
        json!({"person_id":req.person_id,"limit_micros":req.limit_micros}),
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct UnpricedBaselineRequest {
    acknowledge_completed_unpriced_usage: bool,
}

async fn baseline_unpriced_usage<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Path(team): Path<String>,
    Json(req): Json<UnpricedBaselineRequest>,
) -> ApiResult<Json<Value>> {
    if !req.acknowledge_completed_unpriced_usage {
        return Err(Error::Invalid(
            "acknowledgement of completed unpriced usage is required".into(),
        )
        .into());
    }
    let who = principal(&app, &headers).await?;
    let client = app.control.pool.get().await.map_err(Error::from)?;
    let team = crate::registry::team_by_slug(&*client, &team)
        .await?
        .ok_or_else(|| Error::NotFound("team not found".into()))?;
    drop(client);
    let (cutoff, count) = crate::gateway_accounting::GatewayAccounting::new(
        app.control.pool.clone(),
        "gateway-budget-api",
    )?
    .baseline_unpriced_usage(&who, team.id)
    .await?;
    Ok(Json(json!({"cutoff":cutoff,"unpriced_calls":count})))
}

async fn gateway_budgets<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Path(team): Path<String>,
) -> ApiResult<Json<Value>> {
    let who = principal(&app, &headers).await?;
    let user = who
        .user_id()
        .ok_or_else(|| Error::Denied("only a team owner may view gateway budgets".into()))?;
    let client = app.control.pool.get().await.map_err(Error::from)?;
    let team = crate::registry::team_by_slug(&*client, &team)
        .await?
        .ok_or_else(|| Error::NotFound("team not found".into()))?;
    if crate::registry::team_role(&*client, team.id, user).await? != Some(TeamRole::Owner) {
        return Err(Error::Denied("only a team owner may view gateway budgets".into()).into());
    }
    let rows = client.query("SELECT person_id,limit_micros,month::text FROM gateway_budgets WHERE team_id=$1 AND month=(date_trunc('month',clock_timestamp() AT TIME ZONE 'UTC'))::date ORDER BY subject", &[&team.id]).await.map_err(Error::from)?;
    let baseline = client
        .query_opt(
            "SELECT cutoff::text,unpriced_calls FROM gateway_unpriced_baselines WHERE team_id=$1",
            &[&team.id],
        )
        .await
        .map_err(Error::from)?;
    Ok(Json(
        json!({"budgets": rows.iter().map(|r| json!({"person_id":r.get::<_,Option<uuid::Uuid>>(0),"limit_micros":r.get::<_,i64>(1),"month":r.get::<_,String>(2)})).collect::<Vec<_>>(), "unpriced_baseline": baseline.map(|r| json!({"cutoff":r.get::<_,String>(0),"unpriced_calls":r.get::<_,i64>(1)}))}),
    ))
}

async fn all_billing<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Query(q): Query<MonthQuery>,
) -> ApiResult<Json<Value>> {
    let who = principal(&app, &headers).await?;
    let month = month_of(&q)?;
    Ok(Json(json!(app.control.statements(&who, month).await?)))
}

// Historical redaction (docs/plans/historical-redaction.md, slice 5): an
// instance admin's profiles and runs.

async fn redaction_overview<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
) -> ApiResult<Json<Value>> {
    let who = principal(&app, &headers).await?;
    let client = app.control.pool.get().await.map_err(Error::from)?;
    Ok(Json(json!(
        crate::redaction::admin::overview(&*client, &who).await?
    )))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NewRedactionProfile {
    /// Both, or neither for the default profile.
    name: Option<String>,
    rules: Option<Vec<String>>,
}

async fn create_redaction_profile<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Json(req): Json<NewRedactionProfile>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    let who = principal(&app, &headers).await?;
    let mut client = app.control.pool.get().await.map_err(Error::from)?;
    let created = crate::redaction::admin::create(
        &mut client,
        &who,
        req.name.as_deref(),
        req.rules.as_deref(),
    )
    .await?;
    Ok((StatusCode::CREATED, Json(json!(created))))
}

async fn change_redaction_profile<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Path((id, action)): Path<(uuid::Uuid, String)>,
) -> ApiResult<Json<Value>> {
    let who = principal(&app, &headers).await?;
    let mut client = app.control.pool.get().await.map_err(Error::from)?;
    let changed = match action.as_str() {
        "publish" => crate::redaction::admin::publish(&mut client, &who, id).await?,
        "retire" => crate::redaction::admin::retire(&mut client, &who, id).await?,
        _ => return Err(Error::NotFound(format!("no profile action {action}")).into()),
    };
    Ok(Json(json!(changed)))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NewRedactionRun {
    profile: uuid::Uuid,
}

async fn start_redaction_run<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Json(req): Json<NewRedactionRun>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    let who = principal(&app, &headers).await?;
    let mut client = app.control.pool.get().await.map_err(Error::from)?;
    let run = crate::redaction::runs::start(&mut client, &who, req.profile).await?;
    Ok((StatusCode::CREATED, Json(json!(run))))
}

async fn redaction_run<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Path(id): Path<uuid::Uuid>,
) -> ApiResult<Json<Value>> {
    let who = principal(&app, &headers).await?;
    let client = app.control.pool.get().await.map_err(Error::from)?;
    Ok(Json(json!(
        crate::redaction::runs::detail(&*client, &who, id).await?
    )))
}

async fn change_redaction_run<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Path((id, action)): Path<(uuid::Uuid, String)>,
) -> ApiResult<Json<Value>> {
    let who = principal(&app, &headers).await?;
    let mut client = app.control.pool.get().await.map_err(Error::from)?;
    let run = match action.as_str() {
        "pause" => crate::redaction::runs::pause(&mut client, &who, id).await?,
        "resume" => crate::redaction::runs::resume(&mut client, &who, id).await?,
        "cancel" => crate::redaction::runs::cancel(&mut client, &who, id).await?,
        _ => return Err(Error::NotFound(format!("no run action {action}")).into()),
    };
    Ok(Json(json!(run)))
}

async fn host_overview<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
) -> ApiResult<Json<Value>> {
    let who = principal(&app, &headers).await?;
    Ok(Json(json!(app.control.host_overview(&who).await?)))
}

async fn host_capacities<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
) -> ApiResult<Json<Value>> {
    let who = principal(&app, &headers).await?;
    Ok(Json(json!(app.control.host_capacities(&who).await?)))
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
    let scope = EmailScope::Members { team: &team };
    let user = app.control.user_by_email_for(&who, scope, &email).await?;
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
    let scope = EmailScope::Members { team: &team };
    let user = app.control.user_by_email_for(&who, scope, &email).await?;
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

async fn list_accounts<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Path((team, machine)): Path<(String, String)>,
) -> ApiResult<Json<Value>> {
    let who = principal(&app, &headers).await?;
    Ok(Json(json!(
        app.control.machine_accounts(&who, &team, &machine).await?
    )))
}

async fn reprovision_accounts<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Path((team, machine)): Path<(String, String)>,
) -> ApiResult<Json<Value>> {
    let who = principal(&app, &headers).await?;
    Ok(Json(json!(
        app.control
            .reprovision_accounts(&who, &team, &machine)
            .await?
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

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct UsageQuery {
    team: Option<String>,
    scope: Option<String>,
    days: Option<i64>,
    before: Option<i64>,
}

async fn usage<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Query(q): Query<UsageQuery>,
) -> ApiResult<Json<Value>> {
    let who = principal(&app, &headers).await?;
    let team_scope = match q.scope.as_deref().unwrap_or("me") {
        "me" => false,
        "team" => true,
        _ => return Err(Error::Invalid("usage scope must be me or team".into()).into()),
    };
    Ok(Json(
        app.control
            .usage(
                &who,
                q.team.as_deref(),
                team_scope,
                q.days.unwrap_or(30),
                q.before,
            )
            .await?,
    ))
}

async fn list_providers<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Path((team, machine)): Path<(String, String)>,
) -> ApiResult<Json<Value>> {
    let who = principal(&app, &headers).await?;
    Ok(Json(json!(
        app.threads
            .providers(&app.control, &who, &team, &machine)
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
    provider: Option<String>,
    #[serde(default)]
    token_budget: Option<i64>,
    #[serde(default)]
    mode: Option<String>,
    #[serde(default)]
    workdir: Option<String>,
    #[serde(default)]
    verify: Option<String>,
}

/// A pull request comment from GitHub. The signature is the authentication.
async fn github_comment_delivery<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> ApiResult<StatusCode> {
    let header = |name: &str| {
        headers
            .get(name)
            .and_then(|value| value.to_str().ok())
            .unwrap_or("")
    };
    app.threads
        .github_comment_delivery(
            &app.control,
            header("x-github-event"),
            header("x-hub-signature-256"),
            &body,
        )
        .await?;
    Ok(StatusCode::ACCEPTED)
}

/// `GET .../ci/jobs`: finished GitHub Actions jobs and what they used.
async fn ci_jobs<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Path(team): Path<String>,
) -> ApiResult<Json<Value>> {
    let who = principal(&app, &headers).await?;
    app.control.team_for(&who, &team, Action::ViewTeam).await?;
    let client = app.control.pool.get().await.map_err(Error::from)?;
    let jobs = crate::ci::recent_jobs(&*client, &team, 100).await?;
    Ok(Json(json!({ "jobs": jobs })))
}

/// `POST .../routers`: a thread that dispatches and reports, with no shell.
async fn create_router<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Path((team, machine)): Path<(String, String)>,
    Json(req): Json<CreateRouterBody>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    let who = principal(&app, &headers).await?;
    who.require_browser("Creating a router")?;
    let thread = app
        .threads
        .create_router(
            &app.control,
            &who,
            &team,
            &machine,
            NewThread {
                message: req.message,
                title: req.title,
                ..NewThread::default()
            },
        )
        .await?;
    Ok((StatusCode::CREATED, Json(json!({"id": thread.id}))))
}

#[derive(Deserialize)]
struct CreateRouterBody {
    message: String,
    title: Option<String>,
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
        .create_with_provider(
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
            req.provider.as_deref(),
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
    let thread = app
        .threads
        .update_settings(
            &app.control,
            &who,
            id,
            req.mode.as_deref(),
            req.token_budget,
        )
        .await
        .map_err(in_console(&app, format!("/threads/{id}")))?;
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

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CommandBody {
    command: String,
    /// Seconds before the command is killed: 120 by default, at most 1800.
    timeout_secs: Option<u64>,
}

/// The thread's starter runs a command on its machine, as themselves
/// (docs/plans/person-commands.md). Accepted once journaled; the result
/// arrives on the thread's events as `command.result`.
async fn post_command<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Path(id): Path<uuid::Uuid>,
    Json(req): Json<CommandBody>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    let who = principal(&app, &headers).await?;
    let seq = app
        .threads
        .run_command(&app.control, &who, id, &req.command, req.timeout_secs)
        .await?;
    Ok((StatusCode::ACCEPTED, Json(json!({"seq": seq}))))
}

#[derive(Deserialize)]
struct SuccessorBody {
    /// A configured model to continue on.
    model: String,
    /// The successor's first message.
    message: String,
}

/// Continue a thread on another model, in a new thread that starts with its
/// memory (`Threads::succeed`).
async fn create_successor<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Path(id): Path<uuid::Uuid>,
    Json(req): Json<SuccessorBody>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    let who = principal(&app, &headers).await?;
    let thread = app
        .threads
        .succeed(
            &app.control,
            &who,
            id,
            Successor {
                model: req.model,
                message: req.message,
                turn_id: None,
            },
        )
        .await?;
    Ok((StatusCode::CREATED, Json(json!(thread))))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RevertBody {
    /// The journal seq of the person's message to go back to.
    before_seq: i64,
    /// What to send in its place.
    message: String,
    #[serde(default)]
    turn_id: Option<String>,
}

/// Go back to a message the person sent, in a new thread whose memory stops
/// just before it (`Threads::revert`).
async fn revert_thread<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Path(id): Path<uuid::Uuid>,
    Json(req): Json<RevertBody>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    let who = principal(&app, &headers).await?;
    let thread = app
        .threads
        .revert(
            &app.control,
            &who,
            id,
            Revert {
                before_seq: req.before_seq,
                message: req.message,
                turn_id: req.turn_id,
            },
        )
        .await?;
    Ok((StatusCode::CREATED, Json(json!(thread))))
}

async fn reload_configuration<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Path(id): Path<uuid::Uuid>,
    Json(req): Json<crate::threads::ReloadConfiguration>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    let who = principal(&app, &headers).await?;
    let thread = app
        .threads
        .reload_configuration(&app.control, &who, id, req)
        .await?;
    Ok((StatusCode::CREATED, Json(json!(thread))))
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
    if who.is_token() {
        return Err(decision_link(&app, &who, id, DecisionKind::ToolCall, &call).await?);
    }
    app.threads
        .decide(&app.control, &who, id, &call, true)
        .await?;
    Ok(StatusCode::ACCEPTED)
}

/// Where a token is sent to have a person make this decision.
async fn decision_link<R: HostRpc, P: IdentityProvider>(
    app: &App<R, P>,
    who: &Principal,
    thread: uuid::Uuid,
    kind: DecisionKind,
    target: &str,
) -> ApiResult<ApiError> {
    let token = app
        .threads
        .mint_decision_link(&app.control, who, thread, kind, target)
        .await?;
    Ok(ApiError::DecisionLink(format!(
        "{}/decide/{token}",
        app.web.origin
    )))
}

/// A token's refusal, with the console page where a person can do it.
fn in_console<R: HostRpc, P: IdentityProvider>(
    app: &App<R, P>,
    path: String,
) -> impl FnOnce(Error) -> Error {
    let origin = app.web.origin.clone();
    move |err| match err {
        Error::BrowserRequired(message) => {
            Error::BrowserRequired(format!("{message} Open {origin}{path}"))
        }
        other => other,
    }
}

/// `GET /api/v1/decision-links/{token}`: what the link would decide. Uses nothing up.
async fn show_decision_link<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Path(token): Path<String>,
) -> ApiResult<Json<Value>> {
    let who = principal(&app, &headers).await?;
    Ok(Json(
        app.threads
            .decision_link(&app.control, &who, &token)
            .await?,
    ))
}

/// `POST /api/v1/decision-links/{token}/approve`: never on a GET.
async fn approve_decision_link<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Path(token): Path<String>,
) -> ApiResult<Json<Value>> {
    let who = principal(&app, &headers).await?;
    let thread = app
        .threads
        .approve_decision_link(&app.control, &who, &token)
        .await?;
    Ok(Json(json!({ "thread": thread })))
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

/// A person's answers to an `ask` call: `[{id, choices, other}]`, one per
/// question (`threads::questions`).
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ToolAnswer {
    answers: Value,
}

async fn answer_tool<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Path((id, call)): Path<(uuid::Uuid, String)>,
    Json(req): Json<ToolAnswer>,
) -> ApiResult<StatusCode> {
    let who = principal(&app, &headers).await?;
    app.threads
        .answer(&app.control, &who, id, &call, &req.answers)
        .await
        .map_err(in_console(&app, format!("/threads/{id}")))?;
    Ok(StatusCode::ACCEPTED)
}

/// Liveness: the process answers. Unauthenticated and says nothing else.
async fn healthz() -> &'static str {
    "ok\n"
}

/// Readiness: the database answers with the schema this binary expects.
async fn readyz<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
) -> (StatusCode, &'static str) {
    match app.control.ready().await {
        Ok(()) => (StatusCode::OK, "ready\n"),
        Err(_) => (StatusCode::SERVICE_UNAVAILABLE, "not ready\n"),
    }
}

/// Counts for monitoring, behind the configured bearer token. Not served
/// without one; a wrong or missing token is a plain 401.
async fn metrics<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let Some(want) = app.web.metrics_token.as_deref() else {
        return Ok(StatusCode::NOT_FOUND.into_response());
    };
    let given = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .unwrap_or("");
    let same = given.len() == want.len()
        && given
            .bytes()
            .zip(want.bytes())
            .fold(0u8, |acc, (a, b)| acc | (a ^ b))
            == 0;
    if !same {
        return Ok(StatusCode::UNAUTHORIZED.into_response());
    }
    let text = app.control.metrics_text().await?;
    Ok((
        [(
            header::CONTENT_TYPE,
            "text/plain; version=0.0.4; charset=utf-8",
        )],
        text,
    )
        .into_response())
}

/// A native provider's recorded permission requests and their decisions, for
/// anyone who may view the thread. Deciding is the two routes below.
async fn provider_permissions<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Path(id): Path<uuid::Uuid>,
) -> ApiResult<Json<Value>> {
    let who = principal(&app, &headers).await?;
    Ok(Json(json!(
        app.threads
            .provider_sessions()?
            .permissions(&app.control, &who, id)
            .await?
    )))
}

async fn approve_provider_permission<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Path((id, permission)): Path<(uuid::Uuid, uuid::Uuid)>,
) -> ApiResult<StatusCode> {
    let who = principal(&app, &headers).await?;
    if who.is_token() {
        let target = permission.to_string();
        return Err(
            decision_link(&app, &who, id, DecisionKind::ProviderPermission, &target).await?,
        );
    }
    app.threads
        .provider_sessions()?
        .decide_permission(&app.control, &who, id, permission, true)
        .await?;
    Ok(StatusCode::ACCEPTED)
}

async fn deny_provider_permission<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Path((id, permission)): Path<(uuid::Uuid, uuid::Uuid)>,
) -> ApiResult<StatusCode> {
    let who = principal(&app, &headers).await?;
    app.threads
        .provider_sessions()?
        .decide_permission(&app.control, &who, id, permission, false)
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

#[derive(Deserialize)]
struct LandWorktreeBody {
    /// The command the person confirmed. Empty only when settling a past try.
    #[serde(default)]
    check: String,
}

async fn land_worktree<R: HostRpc + 'static, P: IdentityProvider + 'static>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Path((team, machine, id)): Path<(String, String, i64)>,
    Json(body): Json<LandWorktreeBody>,
) -> ApiResult<Json<Value>> {
    let who = principal(&app, &headers).await?;
    let landing = tokio::spawn(async move {
        app.threads
            .land_worktree(&app.control, &who, &team, &machine, id, &body.check)
            .await
    })
    .await
    .map_err(|error| Error::Internal(format!("landing task: {error}")))??;
    Ok(Json(landing))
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

async fn list_loops<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Path((team, machine)): Path<(String, String)>,
) -> ApiResult<Json<Value>> {
    let who = principal(&app, &headers).await?;
    Ok(Json(json!(
        app.threads
            .loops(&app.control, &who, &team, &machine)
            .await?
    )))
}

async fn start_loop<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Path((team, machine)): Path<(String, String)>,
    Json(req): Json<NewLoop>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    let who = principal(&app, &headers).await?;
    let started = app
        .threads
        .start_loop(&app.control, &who, &team, &machine, req)
        .await?;
    Ok((StatusCode::CREATED, Json(started)))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NewEvalSuite {
    name: String,
}

/// The eval harness (docs/plans/eval-harness.md): a team's suites.
async fn list_eval_suites<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Path(team): Path<String>,
) -> ApiResult<Json<Value>> {
    let who = principal(&app, &headers).await?;
    let suites = app.threads.eval_suites(&app.control, &who, &team).await?;
    Ok(Json(json!(suites)))
}

async fn create_eval_suite<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Path(team): Path<String>,
    Json(req): Json<NewEvalSuite>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    let who = principal(&app, &headers).await?;
    let suite = app
        .threads
        .create_eval_suite(&app.control, &who, &team, &req.name)
        .await?;
    Ok((StatusCode::CREATED, Json(json!(suite))))
}

async fn list_eval_cases<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Path((team, suite)): Path<(String, String)>,
) -> ApiResult<Json<Value>> {
    let who = principal(&app, &headers).await?;
    let cases = app
        .threads
        .eval_cases(&app.control, &who, &team, &suite)
        .await?;
    Ok(Json(json!(cases)))
}

async fn add_eval_case<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Path((team, suite)): Path<(String, String)>,
    Json(case): Json<crate::eval::Case>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    let who = principal(&app, &headers).await?;
    let view = app
        .threads
        .add_eval_case(&app.control, &who, &team, &suite, &case)
        .await?;
    Ok((StatusCode::CREATED, Json(json!(view))))
}

async fn remove_eval_case<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Path((team, suite, name)): Path<(String, String, String)>,
) -> ApiResult<Json<Value>> {
    let who = principal(&app, &headers).await?;
    let view = app
        .threads
        .remove_eval_case(&app.control, &who, &team, &suite, &name)
        .await?;
    Ok(Json(json!(view)))
}

async fn start_eval_run<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Path((team, suite)): Path<(String, String)>,
    Json(req): Json<NewRun>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    let who = principal(&app, &headers).await?;
    let run = app
        .threads
        .start_eval_run(&app.control, &who, &team, &suite, req)
        .await?;
    Ok((StatusCode::ACCEPTED, Json(json!(run))))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RecheckRequest {
    #[serde(default)]
    dry_run: bool,
}

/// Run again each verdict of the suite a model change left stale, or with
/// `dry_run`, only list them (docs/plans/eval-tool-sets.md, phase 3).
async fn recheck_evals<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Path((team, suite)): Path<(String, String)>,
    Json(req): Json<RecheckRequest>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    let who = principal(&app, &headers).await?;
    let recheck = app
        .threads
        .recheck_evals(&app.control, &who, &team, &suite, req.dry_run)
        .await?;
    let status = if recheck.queued.is_empty() {
        StatusCode::OK
    } else {
        StatusCode::ACCEPTED
    };
    Ok((status, Json(json!(recheck))))
}

async fn show_eval_run<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Path((team, suite, run)): Path<(String, String, uuid::Uuid)>,
) -> ApiResult<Json<Value>> {
    let who = principal(&app, &headers).await?;
    let view = app.threads.eval_run(&app.control, &who, &team, run).await?;
    if view.suite != suite {
        return Err(Error::NotFound(format!("no eval run {run} in suite {suite}")).into());
    }
    Ok(Json(json!(view)))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct VerdictQuery {
    candidate: String,
    model: String,
    /// The digest of the candidate's `grade_as`; absent when it has none.
    grading: Option<String>,
}

/// The latest passing run that still holds for a configuration digest on a
/// model, or 404.
async fn eval_verdict<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Path((team, suite)): Path<(String, String)>,
    Query(q): Query<VerdictQuery>,
) -> ApiResult<Json<Value>> {
    let who = principal(&app, &headers).await?;
    match app
        .threads
        .eval_verdict(
            &app.control,
            &who,
            &team,
            &suite,
            &q.candidate,
            &q.model,
            q.grading.as_deref(),
        )
        .await?
    {
        Some(run) => Ok(Json(json!(run))),
        None => Err(Error::NotFound(format!(
            "no verdict of suite {suite} holds for that configuration and model"
        ))
        .into()),
    }
}

async fn show_loop<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Path((team, machine, id)): Path<(String, String, uuid::Uuid)>,
) -> ApiResult<Json<Value>> {
    let who = principal(&app, &headers).await?;
    Ok(Json(
        app.threads
            .get_loop(&app.control, &who, &team, &machine, id)
            .await?,
    ))
}

async fn list_boards<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Path((team, machine)): Path<(String, String)>,
) -> ApiResult<Json<Value>> {
    let who = principal(&app, &headers).await?;
    Ok(Json(json!(
        app.threads
            .boards(&app.control, &who, &team, &machine)
            .await?
    )))
}

async fn create_board<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Path((team, machine)): Path<(String, String)>,
    Json(req): Json<NewBoard>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    let who = principal(&app, &headers).await?;
    let board = app
        .threads
        .create_board(&app.control, &who, &team, &machine, req)
        .await?;
    Ok((StatusCode::CREATED, Json(board)))
}

async fn show_board<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Path((team, machine, id)): Path<(String, String, uuid::Uuid)>,
) -> ApiResult<Json<Value>> {
    let who = principal(&app, &headers).await?;
    Ok(Json(
        app.threads
            .board(&app.control, &who, &team, &machine, id)
            .await?,
    ))
}

/// A person's note. Returns the board with its posts.
async fn post_to_board<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Path((team, machine, id)): Path<(String, String, uuid::Uuid)>,
    Json(req): Json<NewPost>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    let who = principal(&app, &headers).await?;
    let board = app
        .threads
        .post_to_board(&app.control, &who, &team, &machine, id, req)
        .await?;
    Ok((StatusCode::CREATED, Json(board)))
}

async fn list_goal_runs<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Path((team, machine)): Path<(String, String)>,
) -> ApiResult<Json<Value>> {
    let who = principal(&app, &headers).await?;
    Ok(Json(json!(
        app.threads
            .goal_runs(&app.control, &who, &team, &machine)
            .await?
    )))
}

/// Start a goal run: its board and its first goal, which waits for a
/// person's decision.
async fn start_goal_run<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Path((team, machine)): Path<(String, String)>,
    Json(req): Json<NewGoalRun>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    let who = principal(&app, &headers).await?;
    let run = app
        .threads
        .start_goal_run(&app.control, &who, &team, &machine, req)
        .await?;
    Ok((StatusCode::CREATED, Json(run)))
}

async fn show_goal_run<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Path((team, machine, id)): Path<(String, String, uuid::Uuid)>,
) -> ApiResult<Json<Value>> {
    let who = principal(&app, &headers).await?;
    Ok(Json(
        app.threads
            .goal_run(&app.control, &who, &team, &machine, id)
            .await?,
    ))
}

/// A person's goal for the next wave.
async fn propose_goal<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Path((team, machine, id)): Path<(String, String, uuid::Uuid)>,
    Json(req): Json<NewGoal>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    let who = principal(&app, &headers).await?;
    let run = app
        .threads
        .propose_goal(&app.control, &who, &team, &machine, id, req)
        .await?;
    Ok((StatusCode::CREATED, Json(run)))
}

/// `accept` or `refuse` a goal.
async fn decide_goal<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Path((team, machine, id, seq, verb)): Path<(String, String, uuid::Uuid, i64, String)>,
) -> ApiResult<Json<Value>> {
    let who = principal(&app, &headers).await?;
    let (control, threads) = (&app.control, &app.threads);
    let run = match verb.as_str() {
        "accept" => {
            threads
                .accept_goal(control, &who, &team, &machine, id, seq)
                .await?
        }
        "refuse" => {
            threads
                .refuse_goal(control, &who, &team, &machine, id, seq)
                .await?
        }
        _ => return Err(Error::NotFound(format!("no goal action {verb}")).into()),
    };
    Ok(Json(run))
}

/// `stop` or `resume` a goal run.
async fn move_goal_run<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Path((team, machine, id, verb)): Path<(String, String, uuid::Uuid, String)>,
) -> ApiResult<Json<Value>> {
    let who = principal(&app, &headers).await?;
    let (control, threads) = (&app.control, &app.threads);
    let run = match verb.as_str() {
        "stop" => {
            threads
                .stop_goal_run(control, &who, &team, &machine, id)
                .await?
        }
        "resume" => {
            threads
                .resume_goal_run(control, &who, &team, &machine, id)
                .await?
        }
        _ => return Err(Error::NotFound(format!("no goal run action {verb}")).into()),
    };
    Ok(Json(run))
}

/// `pause`, `resume` or `stop`.
async fn move_loop<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Path((team, machine, id, verb)): Path<(String, String, uuid::Uuid, String)>,
) -> ApiResult<Json<Value>> {
    let who = principal(&app, &headers).await?;
    let (control, threads) = (&app.control, &app.threads);
    let moved = match verb.as_str() {
        "pause" => {
            threads
                .pause_loop(control, &who, &team, &machine, id)
                .await?
        }
        "resume" => {
            threads
                .resume_loop(control, &who, &team, &machine, id)
                .await?
        }
        "stop" => {
            threads
                .stop_loop(control, &who, &team, &machine, id)
                .await?
        }
        other => return Err(Error::NotFound(format!("no loop action {other}")).into()),
    };
    Ok(Json(moved))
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

#[derive(Deserialize)]
struct RenderQuery {
    /// `light` (the default) or `dark`.
    #[serde(default)]
    scheme: Option<String>,
    /// One of `renders::WIDTHS`; the desktop width by default.
    #[serde(default)]
    width: Option<u32>,
}

/// A page an agent showed (C2-D3): its static snapshot in the scheme asked
/// for, or, for a page from before snapshots, its inert source.
async fn show_render<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Path(id): Path<i64>,
    Query(q): Query<RenderQuery>,
) -> ApiResult<Response> {
    let who = principal(&app, &headers).await?;
    let scheme = match q.scheme.as_deref() {
        None | Some("light") => hearth_render::Scheme::Light,
        Some("dark") => hearth_render::Scheme::Dark,
        Some(_) => return Err(Error::Invalid("scheme: light or dark".into()).into()),
    };
    let width = q.width.unwrap_or(crate::renders::WIDTHS[0]);
    if !crate::renders::WIDTHS.contains(&width) {
        return Err(Error::Invalid(format!("width: one of {:?}", crate::renders::WIDTHS)).into());
    }
    let width = i32::try_from(width).map_err(|e| Error::Invalid(e.to_string()))?;
    Ok(
        match app
            .threads
            .render(&app.control, &who, id, scheme, width)
            .await?
        {
            crate::renders::Served::Snapshot(html) => {
                let mut response = html.into_response();
                crate::renders::static_headers(response.headers_mut());
                response
            }
            crate::renders::Served::Source(html) => {
                let mut response = html.into_response();
                crate::renders::headers(response.headers_mut());
                response
            }
        },
    )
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

async fn link_task_evidence<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Path((team, machine, id)): Path<(String, String, i64)>,
    Json(body): Json<crate::service::task_evidence::EvidenceSource>,
) -> ApiResult<StatusCode> {
    let who = principal(&app, &headers).await?;
    app.control
        .link_task_evidence(&who, &team, &machine, id, body)
        .await?;
    Ok(StatusCode::NO_CONTENT)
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
struct NewTaskBody {
    title: String,
    #[serde(default)]
    detail: String,
    #[serde(default)]
    blocked_by: Vec<i64>,
    #[serde(default)]
    parent: Option<i64>,
}

/// A person adds a task (docs/plans/tasks-surface.md TS-D1).
async fn add_task<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Path((team, machine)): Path<(String, String)>,
    Json(body): Json<NewTaskBody>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    let who = principal(&app, &headers).await?;
    let task = app
        .control
        .add_task(
            &who,
            &team,
            &machine,
            crate::tasks::NewTask {
                title: &body.title,
                detail: &body.detail,
                blocked_by: &body.blocked_by,
                parent: body.parent,
            },
        )
        .await?;
    Ok((StatusCode::CREATED, Json(task)))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CloseTaskBody {
    outcome: String,
    note: String,
}

async fn close_task<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Path((team, machine, id)): Path<(String, String, i64)>,
    Json(body): Json<CloseTaskBody>,
) -> ApiResult<StatusCode> {
    let who = principal(&app, &headers).await?;
    app.control
        .close_task(&who, &team, &machine, id, &body.outcome, &body.note)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Start a thread on a ready task, holding its claim (TS-D2).
async fn start_task<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Path((team, machine, id)): Path<(String, String, i64)>,
    Json(body): Json<StartTask>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    let who = principal(&app, &headers).await?;
    let thread = app
        .threads
        .start_task(&app.control, &who, &team, &machine, id, body)
        .await?;
    Ok((StatusCode::CREATED, Json(json!(thread))))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TeamTasksQuery {
    #[serde(default)]
    state: Option<String>,
    #[serde(default)]
    machine: Option<String>,
}

/// Tasks across a team's machines (TS-D6).
async fn team_tasks<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Path(team): Path<String>,
    Query(q): Query<TeamTasksQuery>,
) -> ApiResult<Json<Value>> {
    let who = principal(&app, &headers).await?;
    Ok(Json(
        app.control
            .team_tasks(&who, &team, q.state.as_deref(), q.machine.as_deref())
            .await?,
    ))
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

    async fn checkpoint_turn(
        &self,
        turn: crate::threads::CheckpointTurn<'_>,
    ) -> crate::Result<crate::threads::PublishedCheckpoint> {
        self.threads
            .provider_sessions()?
            .publish_turn_checkpoint(&self.control, turn)
            .await
    }

    async fn prune_checkpoints(
        &self,
        machine: uuid::Uuid,
        keep: usize,
    ) -> crate::Result<crate::threads::Pruned> {
        self.threads
            .provider_sessions()?
            .prune_checkpoints(&self.control, machine, keep)
            .await
    }

    async fn start_trial(
        &self,
        who: &Principal,
        team: &str,
        machine: &str,
        thread: uuid::Uuid,
        call: &str,
    ) -> crate::Result<String> {
        Ok(self
            .control
            .start_trial(who, team, machine, thread, call)
            .await?
            .name)
    }

    async fn end_trial(&self, who: &Principal, team: &str, trial: &str) -> crate::Result<()> {
        self.control.end_trial(who, team, trial).await
    }

    async fn trial_of_call(&self, thread: uuid::Uuid, call: &str) -> crate::Result<Option<String>> {
        self.control.trial_of_call(thread, call).await
    }
}

#[derive(Deserialize)]
struct AfterQuery {
    after: Option<i64>,
}

/// The thread as server-sent events: every stored event after `after` (or
/// the `Last-Event-ID` a reconnecting browser sends), then live ones as they
/// happen. Stored events carry their `seq` as the SSE id; `delta` events are
/// the model's text streaming and carry none. A client that connects while a
/// reply streams gets `partial` first: the reply so far, which replaces what
/// it streamed before. A client that falls too far behind gets `resync` and
/// reconnects from its last id.
async fn thread_events<R: HostRpc + 'static, P: IdentityProvider + 'static>(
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
    let (stored, receiver, streaming) = app
        .threads
        .subscribe_streaming(&app.control, &who, id, after)
        .await?;
    let last = stored.last().map_or(after, |e| e.seq);
    // The latest event this client gets that ends a reply: text streamed
    // before it is stored text now, so it is not sent again.
    let ended = stored
        .iter()
        .filter(|e| crate::threads::ends_reply(&e.kind))
        .map(|e| e.seq)
        .max()
        .unwrap_or(0);
    let partial = streaming.filter(|s| s.after.is_some_and(|a| a >= ended));
    let sse = |live: &Live| -> Event {
        match live {
            Live::Event(e) => Event::default()
                .id(e.seq.to_string())
                .event("event")
                .json_data(e)
                .unwrap_or_default(),
            Live::Delta { text, .. } => Event::default()
                .event("delta")
                .json_data(json!({ "text": text }))
                .unwrap_or_default(),
        }
    };
    let stream = futures_util::stream::unfold(
        Some((stored.into_iter(), partial, receiver, last, ended)),
        move |state| {
            let app = app.clone();
            let headers = headers.clone();
            async move {
                let (mut stored, mut partial, mut receiver, mut last, mut ended) = state?;
                loop {
                    // Authenticate again for replay, live events, and idle polling.
                    // Never retain the upgrade/request principal as a permanent grant.
                    let who = principal(&app, &headers).await.ok()?;
                    app.threads.show(&app.control, &who, id).await.ok()?;
                    if let Some(event) = stored.next() {
                        return Some((
                            Ok::<_, std::convert::Infallible>(sse(&Live::Event(event))),
                            Some((stored, partial, receiver, last, ended)),
                        ));
                    }
                    if let Some(reply) = partial.take() {
                        if !app.threads.delta_current(id, &reply.owner).await.ok()? {
                            continue;
                        }
                        let event = Event::default()
                            .event("partial")
                            .json_data(json!({ "text": reply.text }))
                            .unwrap_or_default();
                        return Some((Ok(event), Some((stored, partial, receiver, last, ended))));
                    }
                    match tokio::time::timeout(std::time::Duration::from_secs(1), receiver.recv())
                        .await
                    {
                        Err(_) => continue,
                        Ok(Ok(Live::Event(event))) if event.seq <= last => continue,
                        // Streamed before a reply this client has stored.
                        Ok(Ok(Live::Delta { after: Some(a), .. })) if a < ended => continue,
                        Ok(Ok(event)) => {
                            // Access may have changed while recv was suspended.
                            let who = principal(&app, &headers).await.ok()?;
                            app.threads.show(&app.control, &who, id).await.ok()?;
                            if let Live::Delta { ref owner, .. } = event
                                && !app.threads.delta_current(id, owner).await.ok()?
                            {
                                continue;
                            }
                            if let Live::Event(ref e) = event {
                                last = e.seq;
                                if crate::threads::ends_reply(&e.kind) {
                                    ended = ended.max(e.seq);
                                }
                            }
                            return Some((
                                Ok(sse(&event)),
                                Some((stored, partial, receiver, last, ended)),
                            ));
                        }
                        Ok(Err(RecvError::Lagged(_))) => {
                            return Some((
                                Ok(Event::default().event("resync").data(last.to_string())),
                                None,
                            ));
                        }
                        Ok(Err(RecvError::Closed)) => return None,
                    }
                }
            }
        },
    );
    Ok(Sse::new(stream)
        .keep_alive(KeepAlive::default())
        .into_response())
}

async fn warfare_keys<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
) -> ApiResult<Json<Value>> {
    let who = principal(&app, &headers).await?;
    Ok(Json(json!(app.control.warfare_keys(&who).await?)))
}

async fn register_warfare_key<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Json(req): Json<crate::warfare::RegisterWarfareKey>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    let who = principal(&app, &headers).await?;
    Ok((
        StatusCode::CREATED,
        Json(json!(app.control.register_warfare_key(&who, req).await?)),
    ))
}

async fn revoke_warfare_key<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Path(id): Path<uuid::Uuid>,
) -> ApiResult<StatusCode> {
    let who = principal(&app, &headers).await?;
    app.control.revoke_warfare_key(&who, id).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// A curated note's text (docs/plans/notes.md).
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NoteBody {
    text: String,
}

/// A team's skills (docs/plans/skills.md).
async fn team_skills<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Path(team): Path<String>,
) -> ApiResult<Json<Value>> {
    let who = principal(&app, &headers).await?;
    Ok(Json(app.control.team_skills(&who, &team).await?))
}

async fn add_skill_draft<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Path(team): Path<String>,
    Json(draft): Json<crate::skills::Draft>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    let who = principal(&app, &headers).await?;
    let made = app.control.add_skill_draft(&who, &team, &draft).await?;
    Ok((StatusCode::CREATED, Json(made)))
}

/// `publish` (on the run the eval gate finds for this version) or `retire`.
async fn move_skill<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Path((team, id, verb)): Path<(String, uuid::Uuid, String)>,
) -> ApiResult<Json<Value>> {
    let who = principal(&app, &headers).await?;
    let view = match verb.as_str() {
        "publish" => {
            let check = app
                .threads
                .skill_check(&app.control, &who, &team, id)
                .await?;
            app.control.publish_skill(&who, &team, id, &check).await?
        }
        "retire" => app.control.retire_skill(&who, &team, id).await?,
        _ => return Err(Error::NotFound(format!("no skill action {verb}")).into()),
    };
    Ok(Json(view))
}

/// A repository registration (docs/plans/self-improvement.md).
#[derive(Deserialize)]
struct RepoBody {
    repo_key: String,
    default_ref: String,
}

async fn register_repo<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Path(team): Path<String>,
    Json(body): Json<RepoBody>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    let who = principal(&app, &headers).await?;
    let made = app
        .control
        .register_repo(&who, &team, &body.repo_key, &body.default_ref)
        .await?;
    Ok((StatusCode::CREATED, Json(made)))
}

#[derive(Deserialize)]
struct AssociateRepoBody {
    repo: uuid::Uuid,
}

async fn associate_thread_repo<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Path((team, thread)): Path<(String, uuid::Uuid)>,
    Json(body): Json<AssociateRepoBody>,
) -> ApiResult<Json<Value>> {
    let who = principal(&app, &headers).await?;
    Ok(Json(
        app.control
            .associate_thread_repo(&who, &team, thread, body.repo)
            .await?,
    ))
}

#[derive(Deserialize)]
struct ReportQuery {
    week: String,
}

async fn weekly_report<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Path((team, repo)): Path<(String, uuid::Uuid)>,
    Query(q): Query<ReportQuery>,
) -> ApiResult<Json<Value>> {
    let who = principal(&app, &headers).await?;
    Ok(Json(
        app.control
            .weekly_report(&who, &team, repo, &q.week)
            .await?,
    ))
}

/// Observe one eligible published Fleet integration through its home machine.
async fn observe_fleet_keep_rate<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Path((team, integration)): Path<(String, uuid::Uuid)>,
) -> ApiResult<Json<crate::threads::StoredEvent>> {
    let who = principal(&app, &headers).await?;
    Ok(Json(
        app.threads
            .observe_fleet_keep_rate(&app.control, &who, &team, integration)
            .await?,
    ))
}

/// A team's approval rules (docs/plans/approval-rules.md): members list
/// them, admins add and remove them.
async fn team_approval_rules<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Path(team): Path<String>,
) -> ApiResult<Json<Value>> {
    let who = principal(&app, &headers).await?;
    Ok(Json(app.control.approval_rules(&who, &team).await?))
}

async fn add_approval_rule<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Path(team): Path<String>,
    Json(rule): Json<crate::approval_rules::NewRule>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    let who = principal(&app, &headers).await?;
    let tools = app.threads.tool_names();
    let rules = app
        .control
        .add_approval_rule(&who, &team, &rule, &tools)
        .await
        .map_err(in_console(&app, format!("/rules/{team}")))?;
    Ok((StatusCode::CREATED, Json(rules)))
}

async fn remove_approval_rule<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Path((team, id)): Path<(String, i64)>,
) -> ApiResult<StatusCode> {
    let who = principal(&app, &headers).await?;
    app.control
        .remove_approval_rule(&who, &team, id)
        .await
        .map_err(in_console(&app, format!("/rules/{team}")))?;
    Ok(StatusCode::NO_CONTENT)
}

async fn team_notes<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Path(team): Path<String>,
) -> ApiResult<Json<Value>> {
    let who = principal(&app, &headers).await?;
    Ok(Json(app.control.team_notes(&who, &team).await?))
}

async fn add_team_note<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Path(team): Path<String>,
    Json(body): Json<NoteBody>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    let who = principal(&app, &headers).await?;
    // The eval gate (docs/plans/notes.md, phase 3) before the note is added.
    let check = app
        .threads
        .team_note_check(&app.control, &who, &team, &body.text)
        .await?;
    let notes = app
        .control
        .add_team_note(&who, &team, &body.text, &check)
        .await?;
    Ok((StatusCode::CREATED, Json(notes)))
}

async fn remove_team_note<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Path((team, id)): Path<(String, i64)>,
) -> ApiResult<StatusCode> {
    let who = principal(&app, &headers).await?;
    app.control.remove_team_note(&who, &team, id).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn my_notes<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
) -> ApiResult<Json<Value>> {
    let who = principal(&app, &headers).await?;
    Ok(Json(app.control.my_notes(&who).await?))
}

async fn add_my_note<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Json(body): Json<NoteBody>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    let who = principal(&app, &headers).await?;
    let notes = app.control.add_my_note(&who, &body.text).await?;
    Ok((StatusCode::CREATED, Json(notes)))
}

async fn remove_my_note<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Path(id): Path<i64>,
) -> ApiResult<StatusCode> {
    let who = principal(&app, &headers).await?;
    app.control.remove_my_note(&who, id).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Accepting a proposed note may change its text first.
#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct DecideNote {
    #[serde(default)]
    text: Option<String>,
}

/// `accept` (with the text as edited, if it was) or `decline`.
fn note_decision(verb: &str, body: Option<Json<DecideNote>>) -> crate::Result<Decision> {
    let text = body.and_then(|Json(b)| b.text);
    match (verb, text) {
        ("accept", text) => Ok(Decision::Accept(text)),
        ("decline", None) => Ok(Decision::Decline),
        ("decline", Some(_)) => Err(Error::Invalid("declining takes no text".into())),
        (other, _) => Err(Error::NotFound(format!("no proposal action {other}"))),
    }
}

async fn decide_team_note<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Path((team, id, verb)): Path<(String, i64, String)>,
    body: Option<Json<DecideNote>>,
) -> ApiResult<Json<Value>> {
    let who = principal(&app, &headers).await?;
    let decision = note_decision(&verb, body)?;
    let check = match &decision {
        crate::notes::Decision::Accept(edited) => {
            app.threads
                .team_proposal_check(&app.control, &who, &team, id, edited.as_deref())
                .await?
        }
        crate::notes::Decision::Decline => None,
    };
    Ok(Json(
        app.control
            .decide_team_note(&who, &team, id, decision, check.as_ref())
            .await?,
    ))
}

async fn decide_my_note<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Path((id, verb)): Path<(i64, String)>,
    body: Option<Json<DecideNote>>,
) -> ApiResult<Json<Value>> {
    let who = principal(&app, &headers).await?;
    let decision = note_decision(&verb, body)?;
    Ok(Json(app.control.decide_my_note(&who, id, decision).await?))
}

/// Funding is served only by explicitly protected evaluation runtimes.
async fn issue_evaluation_grant<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Path(team): Path<String>,
    Json(request): Json<crate::threads::NewEvaluationGrant>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    let who = principal(&app, &headers).await?;
    let grant = app
        .threads
        .issue_evaluation_grant(&app.control, &who, &team, request)
        .await?;
    Ok((StatusCode::CREATED, Json(json!(grant))))
}

async fn list_evaluation_grants<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Path(team): Path<String>,
) -> ApiResult<Json<Value>> {
    let who = principal(&app, &headers).await?;
    let grants = app
        .threads
        .evaluation_grants(&app.control, &who, &team)
        .await?;
    Ok(Json(json!(grants)))
}

async fn revoke_evaluation_grant<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Path((team, id)): Path<(String, uuid::Uuid)>,
) -> ApiResult<Json<Value>> {
    let who = principal(&app, &headers).await?;
    let grant = app
        .threads
        .revoke_evaluation_grant(&app.control, &who, &team, id)
        .await?;
    Ok(Json(json!(grant)))
}

/// A finding about an interrupted job. This never queues or starts work.
#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
enum ReconcileTarget {
    TeammateAsk {
        ask_id: i64,
    },
    RoutineFiring {
        firing_id: i64,
    },
    Evaluation {
        run_id: uuid::Uuid,
    },
    Compaction {
        model_call_id: i64,
    },
    RedactionShard {
        run_id: uuid::Uuid,
        pass: i16,
        idx: i32,
    },
    RedactionSweep {
        run_id: uuid::Uuid,
        thread_id: uuid::Uuid,
    },
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReconcileRequest {
    job: ReconcileTarget,
    disposition: String,
    evidence: String,
}

/// The canonical key is made only from typed identifiers, never free text.
impl ReconcileTarget {
    fn key(&self) -> (&'static str, String) {
        match self {
            Self::TeammateAsk { ask_id } => ("teammate_ask", ask_id.to_string()),
            Self::RoutineFiring { firing_id } => ("routine_firing", firing_id.to_string()),
            Self::Evaluation { run_id } => ("evaluation", run_id.to_string()),
            Self::Compaction { model_call_id } => ("compaction", model_call_id.to_string()),
            Self::RedactionShard { run_id, pass, idx } => {
                ("redaction_shard", format!("{run_id}:{pass}:{idx}"))
            }
            Self::RedactionSweep { run_id, thread_id } => {
                ("redaction_sweep", format!("{run_id}:{thread_id}"))
            }
        }
    }

    fn from_query(kind: &str, key: &str) -> crate::Result<Self> {
        let invalid = || Error::Invalid("invalid job type or key".into());
        let parts: Vec<_> = key.split(':').collect();
        match (kind, parts.as_slice()) {
            ("teammate_ask", [id]) => Ok(Self::TeammateAsk {
                ask_id: id.parse().map_err(|_| invalid())?,
            }),
            ("routine_firing", [id]) => Ok(Self::RoutineFiring {
                firing_id: id.parse().map_err(|_| invalid())?,
            }),
            ("evaluation", [id]) => Ok(Self::Evaluation {
                run_id: id.parse().map_err(|_| invalid())?,
            }),
            ("compaction", [id]) => Ok(Self::Compaction {
                model_call_id: id.parse().map_err(|_| invalid())?,
            }),
            ("redaction_shard", [run, pass, idx]) => Ok(Self::RedactionShard {
                run_id: run.parse().map_err(|_| invalid())?,
                pass: pass.parse().map_err(|_| invalid())?,
                idx: idx.parse().map_err(|_| invalid())?,
            }),
            ("redaction_sweep", [run, thread]) => Ok(Self::RedactionSweep {
                run_id: run.parse().map_err(|_| invalid())?,
                thread_id: thread.parse().map_err(|_| invalid())?,
            }),
            _ => Err(invalid()),
        }
    }
}

/// Look up and authorize the same target for both reading and writing findings.
async fn reconciliation_scope<R: HostRpc>(
    control: &Control<R>,
    who: &Principal,
    job: &ReconcileTarget,
) -> crate::Result<(Option<uuid::Uuid>, Option<uuid::Uuid>)> {
    let (kind, key) = job.key();
    if matches!(
        job,
        ReconcileTarget::RedactionShard { .. } | ReconcileTarget::RedactionSweep { .. }
    ) {
        crate::redaction::profiles::may_manage(who)?;
        return Ok((None, None));
    }
    let sql = match kind {
        "teammate_ask" => {
            "SELECT m.team_id, m.machine_id, NULL::uuid, NULL::text FROM teammate_asks a JOIN teammates m ON m.id=a.teammate_id WHERE a.id=$1::text::bigint"
        }
        "routine_firing" => {
            "SELECT r.team_id, r.machine_id, NULL::uuid, NULL::text FROM routine_firings f JOIN routines r ON r.id=f.routine_id WHERE f.id=$1::text::bigint"
        }
        "evaluation" => {
            "SELECT s.team_id, NULL::uuid, r.started_by, t.slug FROM eval_runs r JOIN eval_suites s ON s.id=r.suite_id JOIN teams t ON t.id=s.team_id WHERE r.id=$1::text::uuid"
        }
        "compaction" => {
            "SELECT c.team_id, c.machine_id, t.started_by, NULL::text FROM model_calls c JOIN threads t ON t.id=c.thread_id WHERE c.id=$1::text::bigint AND c.purpose='compress' AND strpos(c.owner, ':compact:')>0"
        }
        _ => unreachable!(),
    };
    let client = control.pool.get().await?;
    let row = client
        .query_opt(sql, &[&key])
        .await?
        .ok_or_else(|| Error::NotFound("job not found".into()))?;
    let team: uuid::Uuid = row.get(0);
    let machine: Option<uuid::Uuid> = row.get(1);
    let starter: Option<uuid::Uuid> = row.get(2);
    let slug: Option<String> = row.get(3);
    drop(client);
    match job {
        ReconcileTarget::TeammateAsk { .. } => {
            control
                .require_on(who, Action::UpdateTeammate, team, machine.unwrap())
                .await?
        }
        ReconcileTarget::RoutineFiring { .. } => {
            control
                .require_on(who, Action::UpdateRoutine, team, machine.unwrap())
                .await?
        }
        ReconcileTarget::Compaction { .. } => {
            control
                .require_on(who, Action::MessageThread, team, machine.unwrap())
                .await?
        }
        ReconcileTarget::Evaluation { .. } => {
            control
                .team_for(who, slug.as_deref().unwrap(), Action::ViewTeam)
                .await?;
        }
        _ => unreachable!(),
    }
    if starter.is_some() && who.user_id() != starter {
        return Err(Error::Denied(
            "only the person who started this work may reconcile it".into(),
        ));
    }
    Ok((Some(team), machine))
}

async fn reconcile_job<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Json(request): Json<ReconcileRequest>,
) -> ApiResult<impl IntoResponse> {
    let who = principal(&app, &headers).await?;
    let user = who
        .user_id()
        .ok_or_else(|| Error::Denied("a signed-in person must reconcile the job".into()))?;
    let evidence = request.evidence.trim();
    if evidence.is_empty() || evidence.chars().count() > 2000 {
        return Err(Error::Invalid("evidence must contain 1 to 2000 characters".into()).into());
    }
    if !matches!(
        request.disposition.as_str(),
        "not_started" | "completed" | "partially_completed"
    ) {
        return Err(Error::Invalid("invalid reconciliation disposition".into()).into());
    }
    let (team, machine) = reconciliation_scope(&app.control, &who, &request.job).await?;
    let (kind, key) = request.job.key();
    let state_sql = match kind {
        "teammate_ask" => "SELECT state FROM teammate_asks WHERE id=$1::text::bigint FOR UPDATE",
        "routine_firing" => {
            "SELECT outcome FROM routine_firings WHERE id=$1::text::bigint FOR UPDATE"
        }
        "evaluation" => "SELECT state FROM eval_runs WHERE id=$1::text::uuid FOR UPDATE",
        "compaction" => {
            "SELECT CASE WHEN c.outcome='abandoned' OR (c.outcome='error' AND EXISTS (SELECT 1 FROM thread_events e WHERE e.thread_id=c.thread_id AND e.kind='context.compaction' AND e.payload->>'model_call'=c.id::text AND e.payload->>'reconciliation_required'='true')) THEN 'uncertain' ELSE c.outcome END FROM model_calls c WHERE c.id=$1::text::bigint AND c.purpose='compress' AND strpos(c.owner, ':compact:')>0 FOR UPDATE OF c"
        }
        "redaction_shard" => {
            "SELECT state FROM redaction_shards WHERE run_id=split_part($1, ':', 1)::uuid AND pass=split_part($1, ':', 2)::smallint AND idx=split_part($1, ':', 3)::integer FOR UPDATE"
        }
        "redaction_sweep" => {
            "SELECT sweep_state FROM redaction_deferred WHERE run_id=split_part($1, ':', 1)::uuid AND thread_id=split_part($1, ':', 2)::uuid FOR UPDATE"
        }
        _ => unreachable!(),
    };
    let mut client = app.control.pool.get().await.map_err(Error::from)?;
    let tx = client.transaction().await.map_err(Error::from)?;
    let row = tx
        .query_opt(state_sql, &[&key])
        .await
        .map_err(Error::from)?
        .ok_or_else(|| Error::NotFound("job not found".into()))?;
    let state: Option<String> = row.get(0);
    if state.as_deref() != Some("uncertain") {
        return Err(Error::Conflict("only uncertain jobs can be reconciled".into()).into());
    }
    let reconciliation = uuid::Uuid::new_v4();
    let legacy_id = match request.job {
        ReconcileTarget::TeammateAsk { ask_id } => Some(ask_id),
        ReconcileTarget::RoutineFiring { firing_id } => Some(firing_id),
        _ => None,
    };
    let inserted = if let Some(id) = legacy_id {
        tx.execute("INSERT INTO job_reconciliations (id, job_type, job_id, disposition, evidence, decided_by) VALUES ($1,$2,$3,$4,$5,$6) ON CONFLICT (job_type, job_id) DO NOTHING", &[&reconciliation, &kind, &id, &request.disposition, &evidence, &user]).await.map_err(Error::from)?
    } else {
        tx.execute("INSERT INTO job_reconciliations (id, job_type, job_key, disposition, evidence, decided_by) VALUES ($1,$2,$3,$4,$5,$6) ON CONFLICT (job_type, job_key) DO NOTHING", &[&reconciliation, &kind, &key, &request.disposition, &evidence, &user]).await.map_err(Error::from)?
    };
    if inserted == 0 {
        return Err(Error::Conflict("job is already reconciled".into()).into());
    }
    crate::audit::record(&tx, crate::audit::Event { actor: &who, action: "job.reconciled", outcome: crate::audit::Outcome::Ok,
        team, machine, host: None, detail: json!({"job_type":kind,"job_id":legacy_id,"job_key":key,"reconciliation":reconciliation,"disposition":request.disposition}) }).await?;
    tx.commit().await.map_err(Error::from)?;
    Ok((
        StatusCode::CREATED,
        Json(json!({"id":reconciliation,"disposition":request.disposition})),
    ))
}

#[derive(Deserialize)]
struct ReconciliationQuery {
    job_type: String,
    job_id: Option<String>,
    job_key: Option<String>,
}

async fn get_job_reconciliation<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Query(query): Query<ReconciliationQuery>,
) -> ApiResult<Json<Value>> {
    let who = principal(&app, &headers).await?;
    let raw = match (&query.job_id, &query.job_key) {
        (Some(id), None) | (None, Some(id)) => id,
        _ => return Err(Error::Invalid("supply exactly one job_id or job_key".into()).into()),
    };
    let job = ReconcileTarget::from_query(&query.job_type, raw)?;
    reconciliation_scope(&app.control, &who, &job).await?;
    let (kind, key) = job.key();
    let legacy_id = match &job {
        ReconcileTarget::TeammateAsk { ask_id } => Some(*ask_id),
        ReconcileTarget::RoutineFiring { firing_id } => Some(*firing_id),
        _ => None,
    };
    let compaction_id = match &job {
        ReconcileTarget::Compaction { model_call_id } => Some(*model_call_id),
        _ => None,
    };
    let client = app.control.pool.get().await.map_err(Error::from)?;
    let row = match job {
        ReconcileTarget::TeammateAsk { ask_id } | ReconcileTarget::RoutineFiring { firing_id: ask_id } => client.query_opt("SELECT id, disposition, evidence, decided_by, decided_at::text FROM job_reconciliations WHERE job_type=$1 AND job_id=$2", &[&kind, &ask_id]).await,
        _ => client.query_opt("SELECT id, disposition, evidence, decided_by, decided_at::text FROM job_reconciliations WHERE job_type=$1 AND job_key=$2", &[&kind, &key]).await,
    }.map_err(Error::from)?.ok_or_else(|| Error::NotFound("job has not been reconciled".into()))?;
    let authorization = if let Some(call_id) = compaction_id {
        client.query_opt("SELECT authorized_by, authorized_at::text FROM compaction_authorizations WHERE model_call_id=$1", &[&call_id]).await.map_err(Error::from)?
            .map(|a| json!({"authorized_by":a.get::<_, uuid::Uuid>(0),"authorized_at":a.get::<_, String>(1)}))
    } else {
        None
    };
    Ok(Json(
        json!({"id":row.get::<_, uuid::Uuid>(0),"job_type":kind,"job_id":legacy_id,"job_key":key,"disposition":row.get::<_, String>(1),"evidence":row.get::<_, String>(2),"decided_by":row.get::<_, uuid::Uuid>(3),"decided_at":row.get::<_, String>(4),"future_compaction_authorization":authorization}),
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CompactionAuthorizationRequest {
    model_call_id: i64,
    confirm_future_automatic_compaction: bool,
}

/// Authorizing future work records consent; it does not dispatch a call.
async fn authorize_future_compaction<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Json(request): Json<CompactionAuthorizationRequest>,
) -> ApiResult<impl IntoResponse> {
    let who = principal(&app, &headers).await?;
    let user = who.user_id().ok_or_else(|| {
        Error::Denied("a signed-in person must authorize future compaction".into())
    })?;
    if !request.confirm_future_automatic_compaction {
        return Err(Error::Invalid(
            "confirm that future automatic compaction may make a new provider call".into(),
        )
        .into());
    }
    let target = ReconcileTarget::Compaction {
        model_call_id: request.model_call_id,
    };
    let (team, machine) = reconciliation_scope(&app.control, &who, &target).await?;
    let mut client = app.control.pool.get().await.map_err(Error::from)?;
    let tx = client.transaction().await.map_err(Error::from)?;
    let finding = tx.query_opt(
        "SELECT j.id FROM model_calls c JOIN job_reconciliations j ON j.job_type='compaction' AND j.job_key=c.id::text
         WHERE c.id=$1 AND c.purpose='compress' AND strpos(c.owner, ':compact:')>0
           AND (c.outcome='abandoned' OR (c.outcome='error' AND EXISTS
             (SELECT 1 FROM thread_events e WHERE e.thread_id=c.thread_id AND e.kind='context.compaction'
               AND e.payload->>'model_call'=c.id::text AND e.payload->>'reconciliation_required'='true')))
         FOR UPDATE OF c",
        &[&request.model_call_id],
    ).await.map_err(Error::from)?.ok_or_else(|| Error::Conflict("an uncertain finished compaction and its reconciliation finding are required".into()))?;
    let reconciliation: uuid::Uuid = finding.get(0);
    let inserted = tx.execute(
        "INSERT INTO compaction_authorizations(model_call_id, reconciliation_id, authorized_by) VALUES ($1,$2,$3) ON CONFLICT (model_call_id) DO NOTHING",
        &[&request.model_call_id, &reconciliation, &user],
    ).await.map_err(Error::from)?;
    if inserted == 0 {
        return Err(Error::Conflict(
            "future compaction is already authorized for this call".into(),
        )
        .into());
    }
    crate::audit::record(&tx, crate::audit::Event { actor: &who, action: "compaction.future_authorized", outcome: crate::audit::Outcome::Ok,
        team, machine, host: None, detail: json!({"model_call_id": request.model_call_id, "reconciliation": reconciliation}) }).await?;
    tx.commit().await.map_err(Error::from)?;
    Ok((
        StatusCode::CREATED,
        Json(
            json!({"model_call_id":request.model_call_id,"future_automatic_compaction_authorized":true}),
        ),
    ))
}

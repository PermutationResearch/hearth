//! Authenticated standalone sandbox operations, independent of fleet conversations.
#[path = "review_http.rs"]
mod review;
use super::types::MAX_SEED_BYTES;
use super::{CommandKind, Heartboxes, NewSession, OperationRequest};
use crate::Error;
use crate::auth::IdentityProvider;
use crate::hostrpc::HostRpc;
use crate::http::{ApiError, App, principal};
use axum::extract::{DefaultBodyLimit, Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::routing::{get, post};
use axum::{Json, Router};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::Arc;
use uuid::Uuid;
type Shared<R, P> = State<Arc<App<R, P>>>;
type Response = Result<(StatusCode, Json<Value>), ApiError>;

pub fn routes<R: HostRpc + 'static, P: IdentityProvider + 'static>() -> Router<Arc<App<R, P>>> {
    Router::new()
        .merge(review::routes::<R, P>())
        .route("/api/v1/heartboxes", get(list::<R, P>).post(create::<R, P>))
        .route("/api/v1/heartboxes/{id}", get(status::<R, P>))
        .route("/api/v1/heartboxes/{id}/exec", post(exec::<R, P>))
        .route("/api/v1/heartboxes/{id}/read", post(read::<R, P>))
        .route("/api/v1/heartboxes/{id}/write", post(write::<R, P>))
        .route("/api/v1/heartboxes/{id}/diff", post(diff::<R, P>))
        .route("/api/v1/heartboxes/{id}/collect", post(collect::<R, P>))
        .route("/api/v1/heartboxes/{id}/destroy", post(destroy::<R, P>))
        .route(
            "/api/v1/heartboxes/{id}/commands/{operation}",
            get(command::<R, P>),
        )
        .route(
            "/api/v1/heartboxes/{id}/commands/{operation}/cancel",
            post(cancel::<R, P>),
        )
        .route(
            "/api/v1/heartboxes/{id}/commands/{operation}/output",
            get(output::<R, P>),
        )
        .route(
            "/api/v1/heartboxes/{id}/artifacts/{artifact}/content",
            get(artifact::<R, P>),
        )
        .layer(DefaultBodyLimit::max(92 * 1024 * 1024))
}
fn service<R: HostRpc, P: IdentityProvider>(app: &App<R, P>) -> Result<Arc<Heartboxes>, ApiError> {
    app.control.heartboxes().cloned().ok_or_else(|| {
        Error::Conflict("standalone Heartbox tools are not configured".into()).into()
    })
}
fn encoded(value: impl serde::Serialize, status: StatusCode) -> Response {
    Ok((
        status,
        Json(serde_json::to_value(value).map_err(Error::from)?),
    ))
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Create {
    id: Uuid,
    team: String,
    seed_head: String,
    bundle_base64: String,
}
async fn create<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Json(request): Json<Create>,
) -> Response {
    let who = principal(&app, &headers).await?;
    if request.bundle_base64.len() > MAX_SEED_BYTES.div_ceil(3) * 4 {
        return Err(Error::Invalid("seed exceeds 64 MiB".into()).into());
    }
    let bundle = STANDARD
        .decode(&request.bundle_base64)
        .map_err(|_| Error::Invalid("invalid seed bundle base64".into()))?;
    let session = service(&app)?
        .create(
            &who,
            NewSession {
                id: request.id,
                team: request.team,
                seed_head: request.seed_head,
                bundle,
            },
        )
        .await?;
    encoded(session, StatusCode::ACCEPTED)
}
async fn list<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
) -> Response {
    let who = principal(&app, &headers).await?;
    encoded(service(&app)?.store.list(&who).await?, StatusCode::OK)
}
async fn status<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Response {
    let who = principal(&app, &headers).await?;
    encoded(service(&app)?.store.get(&who, id).await?, StatusCode::OK)
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Exec {
    id: Uuid,
    argv: Vec<String>,
    #[serde(default)]
    timeout_secs: Option<u32>,
}
async fn exec<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Json(request): Json<Exec>,
) -> Response {
    submit(
        &app,
        &headers,
        id,
        OperationRequest {
            id: request.id,
            kind: CommandKind::Exec,
            payload: json!({"argv":request.argv}),
            timeout_secs: request
                .timeout_secs
                .unwrap_or(service(&app)?.settings.max_timeout_secs.min(300)),
        },
        if request.timeout_secs.is_some() {
            Deadline::Explicit
        } else {
            Deadline::Configured
        },
    )
    .await
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Read {
    id: Uuid,
    path: String,
}
async fn read<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Json(request): Json<Read>,
) -> Response {
    submit(
        &app,
        &headers,
        id,
        OperationRequest {
            id: request.id,
            kind: CommandKind::Read,
            payload: json!({"path":request.path}),
            timeout_secs: service(&app)?.settings.max_timeout_secs.min(120),
        },
        Deadline::Configured,
    )
    .await
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Write {
    id: Uuid,
    path: String,
    content_base64: String,
}
async fn write<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Json(request): Json<Write>,
) -> Response {
    submit(
        &app,
        &headers,
        id,
        OperationRequest {
            id: request.id,
            kind: CommandKind::Write,
            payload: json!({"path":request.path,"content_base64":request.content_base64}),
            timeout_secs: service(&app)?.settings.max_timeout_secs.min(120),
        },
        Deadline::Configured,
    )
    .await
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Operation {
    id: Uuid,
}
async fn diff<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Json(request): Json<Operation>,
) -> Response {
    submit(
        &app,
        &headers,
        id,
        OperationRequest {
            id: request.id,
            kind: CommandKind::Diff,
            payload: json!({}),
            timeout_secs: service(&app)?.settings.max_timeout_secs.min(120),
        },
        Deadline::Configured,
    )
    .await
}
async fn collect<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Json(request): Json<Operation>,
) -> Response {
    submit(
        &app,
        &headers,
        id,
        OperationRequest {
            id: request.id,
            kind: CommandKind::Collect,
            payload: json!({}),
            timeout_secs: service(&app)?.settings.max_timeout_secs.min(120),
        },
        Deadline::Configured,
    )
    .await
}
enum Deadline {
    Configured,
    Explicit,
}

async fn submit<R: HostRpc, P: IdentityProvider>(
    app: &App<R, P>,
    headers: &HeaderMap,
    id: Uuid,
    mut request: OperationRequest,
    deadline: Deadline,
) -> Response {
    let who = principal(app, headers).await?;
    let runtime = service(app)?;
    if matches!(deadline, Deadline::Configured) {
        match runtime.store.command(&who, id, request.id).await {
            Ok(existing) => request.timeout_secs = existing.timeout_secs,
            Err(Error::NotFound(_)) => {}
            Err(error) => return Err(error.into()),
        }
    }
    encoded(
        runtime.submit(&who, id, request).await?,
        StatusCode::ACCEPTED,
    )
}
async fn command<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Path((id, operation)): Path<(Uuid, Uuid)>,
) -> Response {
    let who = principal(&app, &headers).await?;
    encoded(
        service(&app)?.store.command(&who, id, operation).await?,
        StatusCode::OK,
    )
}
async fn cancel<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Path((id, operation)): Path<(Uuid, Uuid)>,
) -> Response {
    let who = principal(&app, &headers).await?;
    encoded(
        service(&app)?.cancel(&who, id, operation).await?,
        StatusCode::ACCEPTED,
    )
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Destroy {
    #[serde(default)]
    discard_uncollected_changes: bool,
}
async fn destroy<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Json(request): Json<Destroy>,
) -> Response {
    let who = principal(&app, &headers).await?;
    encoded(
        service(&app)?
            .destroy(&who, id, request.discard_uncollected_changes)
            .await?,
        StatusCode::ACCEPTED,
    )
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Chunk {
    #[serde(default)]
    offset: usize,
    #[serde(default = "chunk_limit")]
    limit: usize,
    stream: Option<String>,
}
fn chunk_limit() -> usize {
    65536
}
async fn output<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Path((id, operation)): Path<(Uuid, Uuid)>,
    Query(chunk): Query<Chunk>,
) -> Response {
    let who = principal(&app, &headers).await?;
    encoded(
        service(&app)?
            .store
            .output_chunk(
                &who,
                id,
                operation,
                chunk.stream.as_deref().unwrap_or("stdout"),
                chunk.offset,
                chunk.limit,
            )
            .await?,
        StatusCode::OK,
    )
}
async fn artifact<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Path((id, artifact)): Path<(Uuid, Uuid)>,
    Query(chunk): Query<Chunk>,
) -> Response {
    let who = principal(&app, &headers).await?;
    encoded(
        service(&app)?
            .store
            .artifact_chunk(&who, id, artifact, chunk.offset, chunk.limit)
            .await?,
        StatusCode::OK,
    )
}

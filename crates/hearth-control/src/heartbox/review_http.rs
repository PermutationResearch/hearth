//! Selected review, canonical publication and historical evidence routes.
use super::{Deadline, Response, Shared, encoded, service, submit};
use crate::auth::IdentityProvider;
use crate::heartbox::publisher::Publications;
use crate::heartbox::review_store::ReviewFileSelection;
use crate::heartbox::{CommandKind, OperationRequest};
use crate::hostrpc::HostRpc;
use crate::http::{ApiError, App, principal};
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::json;
use std::sync::Arc;
use uuid::Uuid;

pub fn routes<R: HostRpc + 'static, P: IdentityProvider + 'static>() -> Router<Arc<App<R, P>>> {
    Router::new()
        .route("/api/v1/heartboxes/{session}/reviews", post(review::<R, P>))
        .route(
            "/api/v1/heartboxes/{session}/reviews/{review}",
            get(metadata::<R, P>),
        )
        .route(
            "/api/v1/heartboxes/{session}/reviews/{review}/content",
            get(content::<R, P>),
        )
        .route(
            "/api/v1/heartboxes/{session}/reviews/{review}/file",
            get(file::<R, P>),
        )
        .route(
            "/api/v1/heartboxes/{session}/reviews/{review}/import",
            post(import::<R, P>),
        )
        .route(
            "/api/v1/heartboxes/{session}/publications/{publication}",
            get(status::<R, P>),
        )
        .route(
            "/api/v1/heartboxes/{session}/publications/{publication}/undo",
            post(undo::<R, P>),
        )
        .route(
            "/api/v1/heartboxes/{session}/publications/{publication}/cancel",
            post(cancel::<R, P>),
        )
        .route(
            "/api/v1/heartboxes/{session}/publications/{publication}/reconcile",
            post(reconcile::<R, P>),
        )
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Selection {
    id: Uuid,
    paths: Vec<String>,
}
async fn review<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Path(session): Path<Uuid>,
    Json(request): Json<Selection>,
) -> Response {
    let paths = super::super::review_types::normalize_paths(request.paths)?;
    let timeout = service(&app)?.settings.max_timeout_secs.min(120);
    submit(
        &app,
        &headers,
        session,
        OperationRequest {
            id: request.id,
            kind: CommandKind::Review,
            payload: json!({"paths":paths}),
            timeout_secs: timeout,
        },
        Deadline::Configured,
    )
    .await
}
async fn metadata<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Path((session, review)): Path<(Uuid, Uuid)>,
) -> Response {
    let who = principal(&app, &headers).await?;
    encoded(
        service(&app)?.reviews.get(&who, session, review).await?,
        StatusCode::OK,
    )
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Chunk {
    #[serde(default)]
    offset: usize,
    #[serde(default = "chunk_default")]
    limit: usize,
}
fn chunk_default() -> usize {
    65536
}
async fn content<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Path((session, review)): Path<(Uuid, Uuid)>,
    Query(q): Query<Chunk>,
) -> Response {
    let who = principal(&app, &headers).await?;
    encoded(
        service(&app)?
            .reviews
            .content_chunk(&who, session, review, q.offset, q.limit)
            .await?,
        StatusCode::OK,
    )
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    path: String,
    #[serde(default = "after")]
    side: String,
    #[serde(default)]
    offset: usize,
    #[serde(default = "chunk_default")]
    limit: usize,
}
fn after() -> String {
    "after".into()
}
async fn file<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Path((session, review)): Path<(Uuid, Uuid)>,
    Query(q): Query<File>,
) -> Response {
    let who = principal(&app, &headers).await?;
    encoded(
        service(&app)?
            .reviews
            .file_chunk(
                &who,
                session,
                review,
                ReviewFileSelection {
                    path: &q.path,
                    side: &q.side,
                },
                q.offset,
                q.limit,
            )
            .await?,
        StatusCode::OK,
    )
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Import {
    id: Uuid,
    project: String,
    /// The manifest hash the review page showed. Required: an import names what it publishes.
    #[serde(default)]
    manifest_sha256: String,
}
async fn import<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Path((session, review)): Path<(Uuid, Uuid)>,
    Json(q): Json<Import>,
) -> Response {
    let who = principal(&app, &headers).await?;
    encoded(
        publications(&app)?
            .import(&who, session, review, q.id, &q.project, &q.manifest_sha256)
            .await?,
        StatusCode::ACCEPTED,
    )
}
fn publications<R: HostRpc, P: IdentityProvider>(
    app: &App<R, P>,
) -> std::result::Result<Arc<Publications>, ApiError> {
    Ok(service(app)?.publications.clone())
}
async fn status<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Path((session, id)): Path<(Uuid, Uuid)>,
) -> Response {
    let who = principal(&app, &headers).await?;
    encoded(
        publications(&app)?.store.get(&who, session, id).await?,
        StatusCode::OK,
    )
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Undo {
    id: Uuid,
}
async fn undo<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Path((session, id)): Path<(Uuid, Uuid)>,
    Json(q): Json<Undo>,
) -> Response {
    let who = principal(&app, &headers).await?;
    encoded(
        publications(&app)?.undo(&who, session, id, q.id).await?,
        StatusCode::ACCEPTED,
    )
}
async fn cancel<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Path((session, id)): Path<(Uuid, Uuid)>,
) -> Response {
    let who = principal(&app, &headers).await?;
    encoded(
        publications(&app)?.cancel(&who, session, id).await?,
        StatusCode::ACCEPTED,
    )
}
async fn reconcile<R: HostRpc, P: IdentityProvider>(
    State(app): Shared<R, P>,
    headers: HeaderMap,
    Path((session, id)): Path<(Uuid, Uuid)>,
) -> Response {
    let who = principal(&app, &headers).await?;
    encoded(
        publications(&app)?.reconcile(&who, session, id).await?,
        StatusCode::ACCEPTED,
    )
}

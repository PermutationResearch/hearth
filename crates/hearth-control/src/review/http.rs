//! Review endpoints share Hearth authentication and CSRF middleware.
use super::{Comment, Context, NewComment, Review};
use crate::auth::IdentityProvider;
use crate::hostrpc::HostRpc;
use crate::http::{ApiError, App, principal};
use axum::extract::{Path, Query, State};
use axum::http::HeaderMap;
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;
use std::sync::Arc;
use uuid::Uuid;

/// Routes merged into the existing authenticated API router.
pub fn routes<R: HostRpc + 'static, P: IdentityProvider + 'static>() -> Router<Arc<App<R, P>>> {
    Router::new()
        .route("/api/v1/threads/{id}/review", get(show::<R, P>))
        .route(
            "/api/v1/threads/{id}/review/comments",
            post(comment::<R, P>),
        )
        .route(
            "/api/v1/threads/{id}/review/comments/{comment}/resolve",
            post(resolve::<R, P>),
        )
        .route("/api/v1/threads/{id}/review/context", post(context::<R, P>))
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Selection {
    source_seq: Option<i64>,
}
async fn show<R: HostRpc, P: IdentityProvider>(
    State(app): State<Arc<App<R, P>>>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Query(query): Query<Selection>,
) -> Result<Json<Review>, ApiError> {
    let who = principal(&app, &headers).await?;
    Ok(Json(
        app.threads
            .review(&app.control, &who, id, query.source_seq)
            .await?,
    ))
}
async fn comment<R: HostRpc, P: IdentityProvider>(
    State(app): State<Arc<App<R, P>>>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Json(body): Json<NewComment>,
) -> Result<Json<Comment>, ApiError> {
    let who = principal(&app, &headers).await?;
    Ok(Json(
        app.threads
            .review_comment(&app.control, &who, id, body)
            .await?,
    ))
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Resolution {
    resolved: bool,
}
async fn resolve<R: HostRpc, P: IdentityProvider>(
    State(app): State<Arc<App<R, P>>>,
    headers: HeaderMap,
    Path((id, comment)): Path<(Uuid, Uuid)>,
    Json(body): Json<Resolution>,
) -> Result<Json<Comment>, ApiError> {
    let who = principal(&app, &headers).await?;
    Ok(Json(
        app.threads
            .review_resolve(&app.control, &who, id, comment, body.resolved)
            .await?,
    ))
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ContextSelection {
    ids: Vec<Uuid>,
}
async fn context<R: HostRpc, P: IdentityProvider>(
    State(app): State<Arc<App<R, P>>>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Json(body): Json<ContextSelection>,
) -> Result<Json<Context>, ApiError> {
    let who = principal(&app, &headers).await?;
    Ok(Json(
        app.threads
            .review_context(&app.control, &who, id, body.ids)
            .await?,
    ))
}

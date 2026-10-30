//! Fleet requests use the same authentication/CSRF middleware as other Hearth routes.
use super::store::{FleetStore, NewFleet};
use crate::auth::IdentityProvider;
use crate::hostrpc::HostRpc;
use crate::http::{ApiError, App, principal};
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::Arc;
use uuid::Uuid;

pub fn router<R: HostRpc + 'static, P: IdentityProvider + 'static>() -> Router<Arc<App<R, P>>> {
    Router::new()
        .route("/api/v1/fleets", post(create::<R, P>))
        .route("/api/v1/fleets/{id}", get(show::<R, P>))
        .route("/api/v1/fleets/{id}/items", post(enqueue::<R, P>))
        .route("/api/v1/fleets/{id}/cancel", post(cancel::<R, P>))
        .route("/api/v1/fleets/{id}/complete", post(complete::<R, P>))
        .route(
            "/api/v1/fleets/{id}/attempts/{attempt}/retention",
            post(retention::<R, P>),
        )
        .route(
            "/api/v1/fleets/{id}/attempts/{attempt}/review",
            post(review::<R, P>),
        )
        .route("/api/v1/threads/{id}/fleets", get(list::<R, P>))
}
async fn create<R: HostRpc, P: IdentityProvider>(
    State(app): State<Arc<App<R, P>>>,
    headers: HeaderMap,
    Json(body): Json<NewFleet>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let who = principal(&app, &headers).await?;
    let store = FleetStore::new(app.control.pool.clone());
    let id = store.create(&who, body).await?;
    Ok((StatusCode::CREATED, Json(store.view(&who, id).await?)))
}
async fn show<R: HostRpc, P: IdentityProvider>(
    State(app): State<Arc<App<R, P>>>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Result<Json<Value>, ApiError> {
    let who = principal(&app, &headers).await?;
    Ok(Json(
        FleetStore::new(app.control.pool.clone())
            .view(&who, id)
            .await?,
    ))
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Enqueue {
    task: i64,
    paths: Vec<String>,
}
async fn enqueue<R: HostRpc, P: IdentityProvider>(
    State(app): State<Arc<App<R, P>>>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Json(body): Json<Enqueue>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let who = principal(&app, &headers).await?;
    let store = FleetStore::new(app.control.pool.clone());
    store.enqueue(&who, id, body.task, body.paths).await?;
    Ok((StatusCode::CREATED, Json(store.view(&who, id).await?)))
}
async fn cancel<R: HostRpc, P: IdentityProvider>(
    State(app): State<Arc<App<R, P>>>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Result<Json<Value>, ApiError> {
    let who = principal(&app, &headers).await?;
    let store = FleetStore::new(app.control.pool.clone());
    store.cancel(&who, id).await?;
    Ok(Json(store.view(&who, id).await?))
}
async fn list<R: HostRpc, P: IdentityProvider>(
    State(app): State<Arc<App<R, P>>>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Result<Json<Value>, ApiError> {
    let who = principal(&app, &headers).await?;
    let store = FleetStore::new(app.control.pool.clone());
    Ok(Json(json!(store.list_for_thread(&who, id).await?)))
}

async fn complete<R: HostRpc, P: IdentityProvider>(
    State(app): State<Arc<App<R, P>>>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Result<Json<Value>, ApiError> {
    let who = principal(&app, &headers).await?;
    let store = FleetStore::new(app.control.pool.clone());
    store.complete(&who, id).await?;
    Ok(Json(store.view(&who, id).await?))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RetentionAuthorization {
    resource: String,
    retain_hours: i32,
    acknowledge_discard: bool,
}
async fn retention<R: HostRpc, P: IdentityProvider>(
    State(app): State<Arc<App<R, P>>>,
    headers: HeaderMap,
    Path((id, attempt)): Path<(Uuid, Uuid)>,
    Json(body): Json<RetentionAuthorization>,
) -> Result<Json<Value>, ApiError> {
    let who = principal(&app, &headers).await?;
    let store = FleetStore::new(app.control.pool.clone());
    store
        .authorize_retention(
            &who,
            id,
            attempt,
            &body.resource,
            body.retain_hours,
            body.acknowledge_discard,
        )
        .await?;
    Ok(Json(store.view(&who, id).await?))
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Decision {
    Approved,
    Rejected,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Review {
    decision: Decision,
    reason: Option<String>,
}
async fn review<R: HostRpc, P: IdentityProvider>(
    State(app): State<Arc<App<R, P>>>,
    headers: HeaderMap,
    Path((id, attempt)): Path<(Uuid, Uuid)>,
    Json(body): Json<Review>,
) -> Result<Json<Value>, ApiError> {
    let who = principal(&app, &headers).await?;
    let store = FleetStore::new(app.control.pool.clone());
    store
        .decide_review(
            &who,
            attempt,
            matches!(body.decision, Decision::Approved),
            body.reason.as_deref(),
        )
        .await?;
    Ok(Json(store.view(&who, id).await?))
}

//! Thread-authorized HTTP access to retained project specifications.
use crate::{
    auth::IdentityProvider,
    hostrpc::HostRpc,
    http::{ApiError, App, principal},
};
use axum::{
    Json, Router,
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    routing::{get, post},
};
use serde_json::{Value, json};
use std::sync::Arc;
use uuid::Uuid;

/// Child router merged into the authenticated control-plane application.
pub fn routes<R: HostRpc + 'static, P: IdentityProvider + 'static>() -> Router<Arc<App<R, P>>> {
    Router::new()
        .route("/api/v1/threads/{id}/specs", get(recorded::<R, P>))
        .route("/api/v1/threads/{id}/specs/refresh", post(refresh::<R, P>))
}
async fn recorded<R: HostRpc, P: IdentityProvider>(
    State(app): State<Arc<App<R, P>>>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Result<Json<Value>, ApiError> {
    let who = principal(&app, &headers).await?;
    Ok(Json(
        app.threads.recorded_specs(&app.control, &who, id).await?,
    ))
}
async fn refresh<R: HostRpc, P: IdentityProvider>(
    State(app): State<Arc<App<R, P>>>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let who = principal(&app, &headers).await?;
    let event = app.threads.refresh_specs(&app.control, &who, id).await?;
    Ok((StatusCode::CREATED, Json(json!(event))))
}

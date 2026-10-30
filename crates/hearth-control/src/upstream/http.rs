//! Upstream sync requests use the same authentication/CSRF middleware as other
//! Hearth routes; authority is decided by the store, never here.
use std::sync::Arc;

use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde_json::{Value, json};
use uuid::Uuid;

use super::Upstream;
use super::store::NewGrant;
use crate::Error;
use crate::auth::IdentityProvider;
use crate::hostrpc::HostRpc;
use crate::http::{ApiError, App, principal};

pub fn routes<R: HostRpc + 'static, P: IdentityProvider + 'static>() -> Router<Arc<App<R, P>>> {
    Router::new()
        .route(
            "/api/v1/threads/{id}/upstream-grants",
            post(create::<R, P>).get(list::<R, P>),
        )
        .route("/api/v1/upstream-grants/{id}/revoke", post(revoke::<R, P>))
        .route("/api/v1/upstream-grants/{id}/sync", post(sync_now::<R, P>))
        .route("/api/v1/upstream-grants/{id}/syncs", get(syncs::<R, P>))
}

fn upstream<R: HostRpc, P: IdentityProvider>(app: &App<R, P>) -> Result<Arc<Upstream>, ApiError> {
    app.control.upstream().cloned().ok_or_else(|| {
        ApiError::Service(Error::NotFound(
            "upstream sync is not configured on this control plane".into(),
        ))
    })
}

async fn create<R: HostRpc, P: IdentityProvider>(
    State(app): State<Arc<App<R, P>>>,
    headers: HeaderMap,
    Path(thread): Path<Uuid>,
    Json(body): Json<NewGrant>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let who = principal(&app, &headers).await?;
    let upstream = upstream(&app)?;
    let id = upstream.store.create_grant(&who, thread, body).await?;
    Ok((StatusCode::CREATED, Json(json!({"id": id}))))
}

async fn list<R: HostRpc, P: IdentityProvider>(
    State(app): State<Arc<App<R, P>>>,
    headers: HeaderMap,
    Path(thread): Path<Uuid>,
) -> Result<Json<Value>, ApiError> {
    let who = principal(&app, &headers).await?;
    let grants = upstream(&app)?
        .store
        .grants_for_thread(&who, thread)
        .await?;
    Ok(Json(json!({"grants": grants})))
}

async fn revoke<R: HostRpc, P: IdentityProvider>(
    State(app): State<Arc<App<R, P>>>,
    headers: HeaderMap,
    Path(grant): Path<Uuid>,
) -> Result<StatusCode, ApiError> {
    let who = principal(&app, &headers).await?;
    upstream(&app)?.store.revoke(&who, grant).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn sync_now<R: HostRpc, P: IdentityProvider>(
    State(app): State<Arc<App<R, P>>>,
    headers: HeaderMap,
    Path(grant): Path<Uuid>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let who = principal(&app, &headers).await?;
    let id = upstream(&app)?.store.request_sync(&who, grant).await?;
    Ok((StatusCode::ACCEPTED, Json(json!({"sync": id}))))
}

async fn syncs<R: HostRpc, P: IdentityProvider>(
    State(app): State<Arc<App<R, P>>>,
    headers: HeaderMap,
    Path(grant): Path<Uuid>,
) -> Result<Json<Value>, ApiError> {
    let who = principal(&app, &headers).await?;
    let syncs = upstream(&app)?.store.syncs(&who, grant).await?;
    Ok(Json(json!({"syncs": syncs})))
}

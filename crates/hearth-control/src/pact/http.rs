//! Session-authenticated PACT client routes; JWKS alone is public.

use super::{Gateway, RegisterBrand, StartConsent};
use crate::Error;
use crate::auth::IdentityProvider;
use crate::hostrpc::HostRpc;
use crate::http::{ApiError, App, principal};
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use hearth_pact::SendMessageRequest;
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::Arc;
use uuid::Uuid;

pub(crate) fn routes<R: HostRpc + 'static, P: IdentityProvider + 'static>() -> Router<Arc<App<R, P>>>
{
    Router::new()
        .route("/.well-known/jwks.json", get(jwks::<R, P>))
        .route(
            "/api/v1/pact/brands",
            get(brands::<R, P>).post(register::<R, P>),
        )
        .route(
            "/api/v1/pact/brands/{brand}/device-code",
            post(start::<R, P>),
        )
        .route(
            "/api/v1/pact/brands/{brand}/message:send",
            post(send::<R, P>),
        )
        .route("/api/v1/pact/device-codes", get(consents::<R, P>))
        .route("/api/v1/pact/device-codes/{id}/poll", post(poll::<R, P>))
        .route(
            "/api/v1/pact/device-codes/{id}/refresh",
            post(refresh::<R, P>),
        )
        .route("/api/v1/pact/device-codes/{id}", delete(forget::<R, P>))
}

fn gateway<R: HostRpc, P: IdentityProvider>(app: &App<R, P>) -> Result<&Gateway, ApiError> {
    app.control
        .pact
        .as_ref()
        .ok_or_else(|| Error::NotFound("PACT is not configured".into()).into())
}

async fn jwks<R: HostRpc, P: IdentityProvider>(
    State(app): State<Arc<App<R, P>>>,
) -> Result<Json<Value>, ApiError> {
    Ok(Json(
        serde_json::to_value(gateway(&app)?.jwks()).map_err(Error::from)?,
    ))
}

async fn brands<R: HostRpc, P: IdentityProvider>(
    State(app): State<Arc<App<R, P>>>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    let who = principal(&app, &headers).await?;
    Ok(Json(json!({"brands":gateway(&app)?.brands(&who).await?})))
}

async fn register<R: HostRpc, P: IdentityProvider>(
    State(app): State<Arc<App<R, P>>>,
    headers: HeaderMap,
    Json(request): Json<RegisterBrand>,
) -> Result<Json<Value>, ApiError> {
    let who = principal(&app, &headers).await?;
    Ok(Json(
        serde_json::to_value(gateway(&app)?.register(&who, request).await?).map_err(Error::from)?,
    ))
}

async fn start<R: HostRpc, P: IdentityProvider>(
    State(app): State<Arc<App<R, P>>>,
    headers: HeaderMap,
    Path(brand): Path<Uuid>,
    Json(request): Json<StartConsent>,
) -> Result<Json<Value>, ApiError> {
    let who = principal(&app, &headers).await?;
    Ok(Json(
        serde_json::to_value(gateway(&app)?.start(&who, brand, request).await?)
            .map_err(Error::from)?,
    ))
}

async fn consents<R: HostRpc, P: IdentityProvider>(
    State(app): State<Arc<App<R, P>>>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    let who = principal(&app, &headers).await?;
    Ok(Json(
        json!({"consents":gateway(&app)?.consents(&who).await?}),
    ))
}

async fn poll<R: HostRpc, P: IdentityProvider>(
    State(app): State<Arc<App<R, P>>>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Result<Json<Value>, ApiError> {
    let who = principal(&app, &headers).await?;
    Ok(Json(
        serde_json::to_value(gateway(&app)?.poll(&who, id).await?).map_err(Error::from)?,
    ))
}

async fn refresh<R: HostRpc, P: IdentityProvider>(
    State(app): State<Arc<App<R, P>>>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Result<Json<Value>, ApiError> {
    let who = principal(&app, &headers).await?;
    Ok(Json(
        serde_json::to_value(gateway(&app)?.refresh(&who, id).await?).map_err(Error::from)?,
    ))
}

async fn forget<R: HostRpc, P: IdentityProvider>(
    State(app): State<Arc<App<R, P>>>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Result<StatusCode, ApiError> {
    let who = principal(&app, &headers).await?;
    gateway(&app)?.forget(&who, id).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
struct Send {
    #[serde(flatten)]
    request: SendMessageRequest,
    delegation_id: Option<Uuid>,
}

async fn send<R: HostRpc, P: IdentityProvider>(
    State(app): State<Arc<App<R, P>>>,
    headers: HeaderMap,
    Path(brand): Path<Uuid>,
    Json(request): Json<Send>,
) -> Result<Response, ApiError> {
    let who = principal(&app, &headers).await?;
    let remote = gateway(&app)?
        .send(&who, brand, request.request, request.delegation_id)
        .await?;
    let mut response = (remote.status, remote.body).into_response();
    for name in [
        header::CONTENT_TYPE,
        header::WWW_AUTHENTICATE,
        header::RETRY_AFTER,
    ] {
        if let Some(value) = remote.headers.get(&name) {
            response.headers_mut().insert(name, value.clone());
        }
    }
    Ok(response)
}

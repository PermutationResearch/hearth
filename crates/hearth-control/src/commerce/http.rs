//! Authenticated browser and paid-MCP routes share the same durable broker.
use super::{NewPurchase, PurchaseBroker, PurchaseView};
use crate::auth::IdentityProvider;
use crate::hostrpc::HostRpc;
use crate::http::{ApiError, App, principal};
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::HeaderMap;
use axum::response::Response;
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::Arc;
use uuid::Uuid;

pub(crate) fn routes<R: HostRpc + 'static, P: IdentityProvider + 'static>() -> Router<Arc<App<R, P>>>
{
    Router::new()
        .route("/api/v1/payment-services", get(catalog::<R, P>))
        .route(
            "/api/v1/threads/{thread}/purchases",
            get(list::<R, P>).post(create::<R, P>),
        )
        .route("/api/v1/purchases/{id}", get(show::<R, P>))
        .route("/api/v1/purchases/{id}/approve", post(approve::<R, P>))
        .route("/api/v1/purchases/{id}/submit", post(submit::<R, P>))
        .route("/api/v1/purchases/{id}/cancel", post(cancel::<R, P>))
        .route("/mcp/{thread}", post(mcp::<R, P>))
}
pub(super) fn broker<R: HostRpc, P: IdentityProvider>(app: &App<R, P>) -> PurchaseBroker {
    PurchaseBroker::new(
        app.control.pool.clone(),
        app.control.payments.clone(),
        app.web.origin.clone(),
    )
}
async fn catalog<R: HostRpc, P: IdentityProvider>(
    State(app): State<Arc<App<R, P>>>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    principal(&app, &headers).await?;
    Ok(Json(broker(&app).catalog()?))
}
async fn list<R: HostRpc, P: IdentityProvider>(
    State(app): State<Arc<App<R, P>>>,
    headers: HeaderMap,
    Path(thread): Path<Uuid>,
) -> Result<Json<Value>, ApiError> {
    let who = principal(&app, &headers).await?;
    Ok(Json(
        json!({"purchases":broker(&app).list(&app.control,&app.threads,&who,thread).await?}),
    ))
}
async fn create<R: HostRpc, P: IdentityProvider>(
    State(app): State<Arc<App<R, P>>>,
    headers: HeaderMap,
    Path(thread): Path<Uuid>,
    Json(input): Json<NewPurchase>,
) -> Result<Json<PurchaseView>, ApiError> {
    let who = principal(&app, &headers).await?;
    Ok(Json(
        broker(&app)
            .create(&app.control, &app.threads, &who, thread, input)
            .await?,
    ))
}
async fn show<R: HostRpc, P: IdentityProvider>(
    State(app): State<Arc<App<R, P>>>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Result<Json<PurchaseView>, ApiError> {
    let who = principal(&app, &headers).await?;
    Ok(Json(
        broker(&app)
            .show(&app.control, &app.threads, &who, id)
            .await?,
    ))
}
async fn approve<R: HostRpc, P: IdentityProvider>(
    State(app): State<Arc<App<R, P>>>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Result<Json<PurchaseView>, ApiError> {
    let who = principal(&app, &headers).await?;
    Ok(Json(
        broker(&app)
            .approve(&app.control, &app.threads, &who, id)
            .await?,
    ))
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Proof {
    proof: Value,
}
async fn submit<R: HostRpc, P: IdentityProvider>(
    State(app): State<Arc<App<R, P>>>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Json(input): Json<Proof>,
) -> Result<Json<PurchaseView>, ApiError> {
    let who = principal(&app, &headers).await?;
    Ok(Json(
        broker(&app)
            .submit(&app.control, &app.threads, &who, id, input.proof)
            .await?,
    ))
}
async fn cancel<R: HostRpc, P: IdentityProvider>(
    State(app): State<Arc<App<R, P>>>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Result<Json<PurchaseView>, ApiError> {
    let who = principal(&app, &headers).await?;
    Ok(Json(
        broker(&app)
            .cancel(&app.control, &app.threads, &who, id)
            .await?,
    ))
}
async fn mcp<R: HostRpc, P: IdentityProvider>(
    State(app): State<Arc<App<R, P>>>,
    headers: HeaderMap,
    Path(thread): Path<Uuid>,
    body: Bytes,
) -> Result<Response, ApiError> {
    let who = principal(&app, &headers).await?;
    super::store::context(&app.control, &app.threads, &who, thread).await?;
    Ok(super::mcp::respond(&app, &who, thread, &body).await)
}

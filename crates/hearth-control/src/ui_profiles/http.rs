use std::sync::Arc;

use axum::extract::State;
use axum::http::HeaderMap;
use axum::routing::get;
use axum::{Json, Router};
use serde_json::{Value, json};

use super::{Preference, Revision, UiProfile};
use crate::auth::IdentityProvider;
use crate::hostrpc::HostRpc;
use crate::http::{ApiError, App, principal};

pub(crate) fn routes<R: HostRpc + 'static, P: IdentityProvider + 'static>() -> Router<Arc<App<R, P>>>
{
    Router::new()
        .route(
            "/api/v1/ui-profiles",
            get(list::<R, P>).post(create::<R, P>),
        )
        .route(
            "/api/v1/me/ui-preferences",
            get(preference::<R, P>).put(select::<R, P>),
        )
}

async fn list<R: HostRpc, P: IdentityProvider>(
    State(app): State<Arc<App<R, P>>>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    let who = principal(&app, &headers).await?;
    Ok(Json(
        json!({"profiles":super::list(&app.control.pool, &who).await?}),
    ))
}

async fn create<R: HostRpc, P: IdentityProvider>(
    State(app): State<Arc<App<R, P>>>,
    headers: HeaderMap,
    Json(profile): Json<UiProfile>,
) -> Result<Json<Revision>, ApiError> {
    let who = principal(&app, &headers).await?;
    Ok(Json(super::create(&app.control.pool, &who, profile).await?))
}

async fn preference<R: HostRpc, P: IdentityProvider>(
    State(app): State<Arc<App<R, P>>>,
    headers: HeaderMap,
) -> Result<Json<Preference>, ApiError> {
    let who = principal(&app, &headers).await?;
    Ok(Json(super::preference(&app.control.pool, &who).await?))
}

async fn select<R: HostRpc, P: IdentityProvider>(
    State(app): State<Arc<App<R, P>>>,
    headers: HeaderMap,
    Json(preference): Json<Preference>,
) -> Result<Json<Preference>, ApiError> {
    let who = principal(&app, &headers).await?;
    Ok(Json(
        super::select(&app.control.pool, &who, preference).await?,
    ))
}

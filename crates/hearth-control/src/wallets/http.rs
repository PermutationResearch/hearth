use std::sync::Arc;

use axum::extract::{Path, State};
use axum::http::HeaderMap;
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use serde_json::{Value, json};
use uuid::Uuid;

use super::{ChallengeRequest, LinkRequest, WalletChallenge, WalletLink};
use crate::Error;
use crate::auth::IdentityProvider;
use crate::hostrpc::HostRpc;
use crate::http::{ApiError, App, principal};

pub(crate) fn routes<R: HostRpc + 'static, P: IdentityProvider + 'static>() -> Router<Arc<App<R, P>>>
{
    Router::new()
        .route("/api/v1/wallets", get(list::<R, P>))
        .route("/api/v1/wallets/challenges", post(challenge::<R, P>))
        .route("/api/v1/wallets/links", post(link::<R, P>))
        .route("/api/v1/wallets/{id}", delete(unlink::<R, P>))
}

async fn list<R: HostRpc, P: IdentityProvider>(
    State(app): State<Arc<App<R, P>>>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    let who = principal(&app, &headers).await?;
    Ok(Json(
        json!({"available":app.control.wallet_proof.is_some(),"wallets":super::list(&app.control.pool,&who).await?}),
    ))
}

async fn challenge<R: HostRpc, P: IdentityProvider>(
    State(app): State<Arc<App<R, P>>>,
    headers: HeaderMap,
    Json(request): Json<ChallengeRequest>,
) -> Result<Json<WalletChallenge>, ApiError> {
    let who = principal(&app, &headers).await?;
    if app.control.wallet_proof.is_none() {
        return Err(Error::Denied("wallet linking is not configured".into()).into());
    }
    Ok(Json(
        super::challenge(&app.control.pool, &who, &app.web.origin, request).await?,
    ))
}

async fn link<R: HostRpc, P: IdentityProvider>(
    State(app): State<Arc<App<R, P>>>,
    headers: HeaderMap,
    Json(request): Json<LinkRequest>,
) -> Result<Json<WalletLink>, ApiError> {
    let who = principal(&app, &headers).await?;
    let verifier = app
        .control
        .wallet_proof
        .as_ref()
        .ok_or_else(|| Error::Denied("wallet linking is not configured".into()))?;
    Ok(Json(
        super::link(&app.control.pool, &who, verifier, request).await?,
    ))
}

async fn unlink<R: HostRpc, P: IdentityProvider>(
    State(app): State<Arc<App<R, P>>>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Result<Json<Value>, ApiError> {
    let who = principal(&app, &headers).await?;
    super::unlink(&app.control.pool, &who, id).await?;
    Ok(Json(json!({})))
}

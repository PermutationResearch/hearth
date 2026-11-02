//! App-scoped ingest grants and journal writes.
use super::*;
use std::sync::Arc;

use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::routing::post;
use axum::{Json, Router};

use crate::auth::IdentityProvider;
use crate::authz::TeamRole;
use crate::http::{ApiError, App, bearer, principal};
use crate::registry;
use crate::secret::{random_token, sha256_hex};

const MAX_BODY_BYTES: usize = 32 * 1024;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NewApp {
    name: String,
    thread_id: Uuid,
}

pub fn routes<R: HostRpc + 'static, P: IdentityProvider + 'static>() -> Router<Arc<App<R, P>>> {
    Router::new()
        .route("/api/v1/teams/{team}/apps", post(create::<R, P>))
        .route("/api/v1/apps/{id}/ingest", post(ingest::<R, P>))
        .route("/api/v1/apps/{id}/revoke", post(revoke::<R, P>))
}

async fn create<R: HostRpc, P: IdentityProvider>(
    State(app): State<Arc<App<R, P>>>,
    headers: HeaderMap,
    Path(team): Path<String>,
    Json(input): Json<NewApp>,
) -> std::result::Result<
    (
        StatusCode,
        [(axum::http::header::HeaderName, &'static str); 1],
        Json<Value>,
    ),
    ApiError,
> {
    let who = principal(&app, &headers).await?;
    let result = app
        .threads
        .create_ingest_app(&app.control, &who, &team, input)
        .await?;
    Ok((
        StatusCode::CREATED,
        [(header::CACHE_CONTROL, "no-store")],
        Json(result),
    ))
}

async fn ingest<R: HostRpc, P: IdentityProvider>(
    State(app): State<Arc<App<R, P>>>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Json(body): Json<Value>,
) -> std::result::Result<(StatusCode, Json<Value>), ApiError> {
    let token = bearer(&headers).ok_or_else(|| Error::Denied("invalid app grant".into()))?;
    let event = app.threads.app_ingest(id, token, body).await?;
    Ok((
        StatusCode::CREATED,
        Json(json!({"thread_id":event.0,"seq":event.1})),
    ))
}

async fn revoke<R: HostRpc, P: IdentityProvider>(
    State(app): State<Arc<App<R, P>>>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> std::result::Result<StatusCode, ApiError> {
    let who = principal(&app, &headers).await?;
    app.threads
        .revoke_ingest_app(&app.control, &who, id)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

impl Threads {
    async fn create_ingest_app<R: HostRpc>(
        &self,
        control: &Control<R>,
        who: &Principal,
        slug: &str,
        input: NewApp,
    ) -> Result<Value> {
        let person = who
            .user_id()
            .ok_or_else(|| Error::Denied("only team owners create apps".into()))?;
        if input.name.trim() != input.name
            || input.name.is_empty()
            || input.name.len() > 100
            || input.name.chars().any(char::is_control)
        {
            return Err(Error::Invalid(
                "app name must be 1..=100 printable bytes".into(),
            ));
        }
        let team = control.team_for(who, slug, Action::ViewTeam).await?;
        let client = self.inner.pool.get().await?;
        if registry::team_role(&*client, team.id, person).await? != Some(TeamRole::Owner) {
            return Err(Error::Denied("only team owners create apps".into()));
        }
        drop(client);
        let thread = self
            .authorized(control, who, input.thread_id, Action::ViewThread)
            .await?;
        if thread.team_id != team.id {
            return Err(Error::Denied("thread is outside the app team".into()));
        }
        let id = Uuid::new_v4();
        let token = random_token(32)?;
        let mut client = self.inner.pool.get().await?;
        let tx = client.transaction().await?;
        tx.execute(
            "INSERT INTO apps(id,team_id,owner_id,thread_id,name) VALUES($1,$2,$3,$4,$5)",
            &[&id, &team.id, &person, &input.thread_id, &input.name],
        )
        .await?;
        tx.execute("INSERT INTO app_ingest_grants(id,app_id,token_sha256,scope,expires_at) VALUES($1,$2,$3,'POST /ingest',clock_timestamp()+interval '24 hours')", &[&Uuid::new_v4(),&id,&sha256_hex(&token)]).await?;
        tx.commit().await?;
        Ok(json!({"id":id,"thread_id":input.thread_id,"token":token,"expires_in_seconds":86400}))
    }

    async fn app_ingest(&self, app_id: Uuid, token: &str, body: Value) -> Result<(Uuid, i64)> {
        let serialized = serde_json::to_string(&body)?;
        if token.len() != 43 || serialized.len() > MAX_BODY_BYTES || serialized.contains(token) {
            return Err(Error::Denied("invalid app grant or payload".into()));
        }
        let mut client = self.inner.pool.get().await?;
        let tx = client.transaction().await?;
        let row = tx
            .query_opt("SELECT thread_id FROM apps WHERE id=$1", &[&app_id])
            .await?
            .ok_or_else(|| Error::Denied("invalid app grant".into()))?;
        let thread: Uuid = row.get(0);
        lock(&tx, thread).await?;
        let valid = tx.query_opt("SELECT id FROM app_ingest_grants WHERE app_id=$1 AND token_sha256=$2 AND scope='POST /ingest' AND revoked_at IS NULL AND expires_at>clock_timestamp() FOR UPDATE", &[&app_id,&sha256_hex(token)]).await?.is_some();
        if !valid {
            return Err(Error::Denied("invalid app grant".into()));
        }
        let event = insert_event(
            &tx,
            thread,
            &Principal::System,
            "app.ingest",
            json!({"app_id":app_id,"body":body}),
        )
        .await?;
        tx.commit().await?;
        self.publish(thread, Live::Event(event.clone()));
        Ok((thread, event.seq))
    }

    async fn revoke_ingest_app<R: HostRpc>(
        &self,
        control: &Control<R>,
        who: &Principal,
        app_id: Uuid,
    ) -> Result<()> {
        let person = who
            .user_id()
            .ok_or_else(|| Error::Denied("only team owners revoke app grants".into()))?;
        let client = self.inner.pool.get().await?;
        let row = client
            .query_opt("SELECT team_id,thread_id FROM apps WHERE id=$1", &[&app_id])
            .await?
            .ok_or_else(|| Error::NotFound("app not found".into()))?;
        let team: Uuid = row.get(0);
        let thread: Uuid = row.get(1);
        if registry::team_role(&*client, team, person).await? != Some(TeamRole::Owner) {
            return Err(Error::Denied("only team owners revoke app grants".into()));
        }
        drop(client);
        self.authorized(control, who, thread, Action::ViewThread)
            .await?;
        let mut client = self.inner.pool.get().await?;
        let tx = client.transaction().await?;
        tx.execute("UPDATE app_ingest_grants SET revoked_at=coalesce(revoked_at,clock_timestamp()) WHERE app_id=$1", &[&app_id]).await?;
        tx.commit().await?;
        Ok(())
    }
}

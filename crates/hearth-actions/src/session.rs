//! The message session: the long poll, its acknowledgement, and acquiring jobs.

use std::future::Future;
use std::sync::{Arc, Mutex};

use reqwest::Method;
use url::Url;

use crate::client::Client;
use crate::error::{ApiKind, Error, Result};
use crate::http::Call;
use crate::secret::Secret;
use crate::wire::{
    Listed, Message, MessageId, RequestId, ScaleSetId, Statistics, WireSession, parse_message,
};

/// Holds a scale set for its owner until [`Session::close`]. Dropping one leaves
/// the session open at GitHub. Polling and acquiring may run at the same time.
pub struct Session {
    client: Client,
    scale_set: ScaleSetId,
    state: Mutex<Arc<State>>,
    refreshing: tokio::sync::Mutex<()>,
}

struct State {
    id: String,
    queue_url: Url,
    token: Secret,
    statistics: Option<Statistics>,
}

impl std::fmt::Debug for Session {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Session")
            .field("scale_set", &self.scale_set)
            .finish_non_exhaustive()
    }
}

impl Session {
    pub(crate) async fn open(client: Client, scale_set: ScaleSetId, owner: &str) -> Result<Self> {
        // The Go client's zero UUID is on the wire, so it is here too.
        let body = serde_json::json!({
            "sessionId": "00000000-0000-0000-0000-000000000000",
            "ownerName": owner,
        });
        let path = format!("/{}/{scale_set}/sessions", client.scale_sets_path());
        let created: WireSession = client
            .actions(
                Method::POST,
                &path,
                &[],
                Some(serde_json::to_vec(&body).map_err(|e| Error::Invalid(e.to_string()))?),
            )
            .await?
            .json(200)?;
        let state = state_from(created)?;
        Ok(Self {
            client,
            scale_set,
            state: Mutex::new(Arc::new(state)),
            refreshing: tokio::sync::Mutex::new(()),
        })
    }

    /// The statistics GitHub last gave with the session itself, for the first
    /// scaling decision before any message arrives.
    pub fn statistics(&self) -> Option<Statistics> {
        self.current().statistics
    }

    /// Waits for the next message, up to about 50 s. `None` means nothing arrived,
    /// so poll again. `max_capacity` tells GitHub how many jobs to assign here.
    /// Delete each message once it is acted on, or it is delivered again.
    pub async fn get_message(
        &self,
        last: Option<MessageId>,
        max_capacity: u32,
    ) -> Result<Option<Message>> {
        self.refreshing_once(|state| self.get_message_with(state, last, max_capacity))
            .await
    }

    /// Acknowledges a message.
    pub async fn delete_message(&self, id: MessageId) -> Result<()> {
        self.refreshing_once(|state| self.delete_message_with(state, id))
            .await
    }

    /// Takes offered jobs, and returns the ones actually acquired. Repeating this
    /// for a job already acquired does nothing, so a redelivered message is safe.
    pub async fn acquire_jobs(&self, ids: &[RequestId]) -> Result<Vec<RequestId>> {
        self.refreshing_once(|state| self.acquire_jobs_with(state, ids))
            .await
    }

    /// Lets go of the scale set, so another session can take it.
    pub async fn close(self) -> Result<()> {
        let state = self.current();
        let path = self.session_path(&state.id);
        self.client
            .actions(Method::DELETE, &path, &[], None)
            .await?
            .expect(204)?;
        Ok(())
    }

    fn current(&self) -> Arc<State> {
        self.state.lock().expect("session lock").clone()
    }

    fn session_path(&self, id: &str) -> String {
        format!(
            "/{}/{}/sessions/{id}",
            self.client.scale_sets_path(),
            self.scale_set
        )
    }

    /// Runs `attempt`, and once more after refreshing the session if GitHub says
    /// its queue token has expired.
    async fn refreshing_once<T, F, Fut>(&self, attempt: F) -> Result<T>
    where
        F: Fn(Arc<State>) -> Fut,
        Fut: Future<Output = Result<T>>,
    {
        let state = self.current();
        match attempt(state.clone()).await {
            Err(e) if e.api_kind() == Some(ApiKind::QueueTokenExpired) => {
                self.refresh(&state).await?;
                attempt(self.current()).await
            }
            other => other,
        }
    }

    /// Replaces the expired `seen` state, unless another task already has.
    async fn refresh(&self, seen: &Arc<State>) -> Result<()> {
        let _refreshing = self.refreshing.lock().await;
        if !Arc::ptr_eq(seen, &self.current()) {
            return Ok(());
        }
        let refreshed: WireSession = self
            .client
            .actions(Method::PATCH, &self.session_path(&seen.id), &[], None)
            .await?
            .json(200)?;
        *self.state.lock().expect("session lock") = Arc::new(state_from(refreshed)?);
        Ok(())
    }

    async fn get_message_with(
        &self,
        state: Arc<State>,
        last: Option<MessageId>,
        max_capacity: u32,
    ) -> Result<Option<Message>> {
        let mut url = state.queue_url.clone();
        if let Some(last) = last.filter(|id| id.0 > 0) {
            let others: Vec<(String, String)> = url
                .query_pairs()
                .filter(|(k, _)| k != "lastMessageId")
                .map(|(k, v)| (k.into_owned(), v.into_owned()))
                .collect();
            url.query_pairs_mut()
                .clear()
                .extend_pairs(others)
                .append_pair("lastMessageId", &last.to_string());
        }
        let mut call = Call::new(Method::GET, url)
            .header("accept", "application/json; api-version=6.0-preview")
            .header("authorization", format!("Bearer {}", state.token.expose()))
            .header("user-agent", self.client.user_agent())
            .header("x-scalesetmaxcapacity", max_capacity.to_string());
        call.poll = true;
        let response = self.client.send(&call).await?;
        match response.status {
            202 => Ok(None),
            200 => parse_message(&response.body)
                .map(Some)
                .map_err(|message| response.decode_error(message)),
            401 => Err(expired(response.into_error())),
            _ => Err(Error::Api(Box::new(response.into_error()))),
        }
    }

    async fn delete_message_with(&self, state: Arc<State>, id: MessageId) -> Result<()> {
        let mut url = state.queue_url.clone();
        url.path_segments_mut()
            .map_err(|()| Error::Invalid("the message queue URL has no path".into()))?
            .pop_if_empty()
            .push(&id.to_string());
        let call = Call::new(Method::DELETE, url)
            .header("content-type", "application/json")
            .header("authorization", format!("Bearer {}", state.token.expose()))
            .header("user-agent", self.client.user_agent());
        let response = self.client.send(&call).await?;
        match response.status {
            204 => Ok(()),
            401 => Err(expired(response.into_error())),
            _ => Err(Error::Api(Box::new(response.into_error()))),
        }
    }

    async fn acquire_jobs_with(
        &self,
        state: Arc<State>,
        ids: &[RequestId],
    ) -> Result<Vec<RequestId>> {
        let path = format!(
            "/{}/{}/acquirejobs",
            self.client.scale_sets_path(),
            self.scale_set
        );
        let body = serde_json::to_vec(ids).map_err(|e| Error::Invalid(e.to_string()))?;
        let mut call = self
            .client
            .actions_call(Method::POST, &path, &[], Some(body))
            .await?;
        // This one request carries the queue token, not the admin token.
        call.headers.retain(|(name, _)| *name != "authorization");
        let call = call.header("authorization", format!("Bearer {}", state.token.expose()));
        let response = self.client.send(&call).await?;
        match response.status {
            401 => Err(expired(response.into_error())),
            _ => {
                let list: Listed<RequestId> = response.json(200)?;
                Ok(list.value)
            }
        }
    }
}

fn expired(mut error: crate::error::ApiError) -> Error {
    error.kind = ApiKind::QueueTokenExpired;
    Error::Api(Box::new(error))
}

fn state_from(session: WireSession) -> Result<State> {
    let queue_url = Url::parse(&session.message_queue_url)
        .ok()
        .filter(|u| matches!(u.scheme(), "https" | "http"))
        .ok_or_else(|| Error::Invalid("the session's message queue URL is not usable".into()))?;
    Ok(State {
        id: session.session_id,
        queue_url,
        token: session.message_queue_access_token,
        statistics: session.statistics,
    })
}

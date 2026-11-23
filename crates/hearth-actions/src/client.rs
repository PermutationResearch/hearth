//! App sign-in and the calls that need only the admin token.

use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use jsonwebtoken::{Algorithm, EncodingKey, Header};
use reqwest::Method;
use serde::{Deserialize, Serialize};
use url::Url;

use crate::http::{Call, Http, Response, RetryOptions};
use crate::secret::Secret;
use crate::session::Session;
use crate::target::Target;
use crate::wire::{
    JitConfig, Listed, NewScaleSet, RunnerGroup, RunnerGroupId, RunnerId, RunnerRef, ScaleSet,
    ScaleSetId,
};
use crate::{Error, Result};

const SCALE_SETS: &str = "_apis/runtime/runnerscalesets";
const RUNNERS: &str = "_apis/distributedtask/pools/0/agents";
const RUNNER_GROUPS: &str = "/_apis/runtime/runnergroups/";
const API_VERSION: &str = "6.0-preview";
/// An admin token this close to expiry is replaced before use.
const ADMIN_TOKEN_MARGIN: Duration = Duration::from_secs(60);
/// A fresh registration token is not always usable at once, so this exchange
/// alone also retries these.
const REGISTRATION_RETRIES: &[u16] = &[401, 403];

/// What GitHub says about a repository.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Repository {
    pub id: i64,
    #[serde(default)]
    pub private: bool,
    #[serde(default)]
    pub default_branch: String,
}

pub struct ClientConfig {
    pub target: Target,
    /// The App's client ID (its numeric App ID also works).
    pub client_id: String,
    pub installation_id: i64,
    /// The App's RSA key, PEM encoded.
    pub private_key_pem: Secret,
    /// Names this software to GitHub, in the `User-Agent`.
    pub system: String,
    pub subsystem: String,
    /// The REST API. Required for any host but github.com.
    pub api_base: Option<Url>,
    pub retry: RetryOptions,
}

/// Cheap to clone, and safe to share: an expiring admin token is replaced once,
/// however many tasks need it.
#[derive(Clone)]
pub struct Client {
    inner: Arc<Inner>,
}

struct Inner {
    http: Http,
    target: Target,
    api_base: Url,
    client_id: String,
    installation_id: i64,
    key: EncodingKey,
    user_agent: String,
    admin: Mutex<Option<Arc<AdminToken>>>,
    refreshing: tokio::sync::Mutex<()>,
}

struct AdminToken {
    service_url: String,
    authorization: Secret,
    expires_at: u64,
}

impl std::fmt::Debug for Client {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Client")
            .field("target", &self.inner.target)
            .field("api_base", &self.inner.api_base.as_str())
            .finish_non_exhaustive()
    }
}

impl Client {
    pub fn new(config: ClientConfig) -> Result<Self> {
        if config.client_id.trim().is_empty() {
            return Err(Error::Invalid("the App's client ID is required".into()));
        }
        if config.installation_id <= 0 {
            return Err(Error::Invalid(
                "the App's installation ID is required".into(),
            ));
        }
        let key = EncodingKey::from_rsa_pem(config.private_key_pem.expose().as_bytes())
            // The library's error names the problem, not the key.
            .map_err(|e| Error::Invalid(format!("the App's private key: {e}")))?;
        let api_base = config
            .api_base
            .or_else(|| config.target.default_api_base())
            .ok_or_else(|| {
                Error::Invalid(format!(
                    "{} is not github.com, so it needs api_base",
                    config.target.url()
                ))
            })?;
        let user_agent = serde_json::json!({
            "system": config.system,
            "version": env!("CARGO_PKG_VERSION"),
            "commit_sha": "unknown",
            "scale_set_id": 0,
            "subsystem": config.subsystem,
            "build_version": env!("CARGO_PKG_VERSION"),
            "build_commit_sha": "unknown",
            "kind": "scaleset",
        })
        .to_string();
        Ok(Self {
            inner: Arc::new(Inner {
                http: Http::new(config.retry)?,
                target: config.target,
                api_base,
                client_id: config.client_id,
                installation_id: config.installation_id,
                key,
                user_agent,
                admin: Mutex::new(None),
                refreshing: tokio::sync::Mutex::new(()),
            }),
        })
    }

    /// The runner group named `name`. Exactly one must exist.
    pub async fn runner_group(&self, name: &str) -> Result<RunnerGroup> {
        let response = self
            .actions(Method::GET, RUNNER_GROUPS, &[("groupName", name)], None)
            .await?;
        let list: Listed<RunnerGroup> = response.json(200)?;
        match (list.count, list.value.into_iter().next()) {
            (1, Some(group)) => Ok(group),
            (count, _) => Err(Error::Invalid(format!(
                "{count} runner groups are named {name:?}"
            ))),
        }
    }

    /// The scale set named `name` in `group`, if there is one.
    pub async fn scale_set(&self, group: RunnerGroupId, name: &str) -> Result<Option<ScaleSet>> {
        let group = group.to_string();
        let response = self
            .actions(
                Method::GET,
                SCALE_SETS,
                &[("runnerGroupId", group.as_str()), ("name", name)],
                None,
            )
            .await?;
        let list: Listed<ScaleSet> = response.json(200)?;
        match (list.count, list.value.into_iter().next()) {
            (0, _) => Ok(None),
            (1, Some(set)) => Ok(Some(set)),
            (count, _) => Err(Error::Invalid(format!(
                "{count} scale sets are named {name:?}"
            ))),
        }
    }

    pub async fn create_scale_set(&self, new: &NewScaleSet) -> Result<ScaleSet> {
        let body = new.to_body()?;
        self.actions(Method::POST, SCALE_SETS, &[], Some(body))
            .await?
            .json(200)
    }

    pub async fn delete_scale_set(&self, id: ScaleSetId) -> Result<()> {
        self.actions(Method::DELETE, &format!("/{SCALE_SETS}/{id}"), &[], None)
            .await?
            .expect(204)?;
        Ok(())
    }

    /// A single-use runner registration for scale set `id`. GitHub, not this call,
    /// chooses which job the runner takes.
    pub async fn generate_jit_config(
        &self,
        id: ScaleSetId,
        runner_name: &str,
        work_folder: &str,
    ) -> Result<JitConfig> {
        #[derive(Serialize)]
        struct Setting<'a> {
            name: &'a str,
            #[serde(rename = "workFolder")]
            work_folder: &'a str,
        }
        let body = serde_json::to_vec(&Setting {
            name: runner_name,
            work_folder,
        })
        .map_err(|e| Error::Invalid(e.to_string()))?;
        self.actions(
            Method::POST,
            &format!("/{SCALE_SETS}/{id}/generatejitconfig"),
            &[],
            Some(body),
        )
        .await?
        .json(200)
    }

    /// The runner named `name`, if it is registered.
    pub async fn runner_by_name(&self, name: &str) -> Result<Option<RunnerRef>> {
        let response = self
            .actions(Method::GET, RUNNERS, &[("agentName", name)], None)
            .await?;
        let list: Listed<RunnerRef> = response.json(200)?;
        match (list.count, list.value.into_iter().next()) {
            (0, _) => Ok(None),
            (1, Some(runner)) => Ok(Some(runner)),
            (count, _) => Err(Error::Invalid(format!(
                "{count} runners are named {name:?}"
            ))),
        }
    }

    /// Removes a runner from its scale set. A busy runner keeps its job, and this
    /// returns [`crate::ApiKind::JobStillRunning`].
    pub async fn remove_runner(&self, id: RunnerId) -> Result<()> {
        self.actions(Method::DELETE, &format!("/{RUNNERS}/{id}"), &[], None)
            .await?
            .expect(204)?;
        Ok(())
    }

    /// The repository this client serves: its id, for the job gate, and whether
    /// it is private. Only a repository target has one.
    pub async fn repository(&self) -> Result<Repository> {
        let crate::target::Scope::Repository { owner, repo } = self.inner.target.scope() else {
            return Err(Error::Invalid(
                "this target is an organization, not a repository".into(),
            ));
        };
        let installation = self.installation_token().await?;
        let call = Call::new(
            Method::GET,
            self.api_url(&format!("/repos/{owner}/{repo}"))?,
        )
        .header("accept", "application/vnd.github+json")
        .header("authorization", format!("Bearer {}", installation.expose()))
        .header("user-agent", self.user_agent());
        self.send(&call).await?.json(200)
    }

    /// Whether a workflow run is over. The App needs Actions read permission.
    pub async fn run_completed(&self, owner: &str, repo: &str, run: i64) -> Result<bool> {
        Ok(self.workflow_run(owner, repo, run).await?.status == "completed")
    }

    /// Whether a workflow run was a push to `branch` of this repository. A job's
    /// workflow ref cannot say: a reusable workflow's names its own ref.
    pub async fn run_is_push_to(
        &self,
        owner: &str,
        repo: &str,
        run: i64,
        branch: &str,
    ) -> Result<bool> {
        let found = self.workflow_run(owner, repo, run).await?;
        Ok(found.event == "push" && found.head_branch == branch)
    }

    async fn workflow_run(&self, owner: &str, repo: &str, run: i64) -> Result<WorkflowRun> {
        let installation = self.installation_token().await?;
        let call = Call::new(
            Method::GET,
            self.api_url(&format!("/repos/{owner}/{repo}/actions/runs/{run}"))?,
        )
        .header("accept", "application/vnd.github+json")
        .header("authorization", format!("Bearer {}", installation.expose()))
        .header("user-agent", self.user_agent());
        self.send(&call).await?.json(200)
    }

    /// Takes the message session of scale set `id`. One session holds a scale set
    /// at a time, and another's returns [`crate::ApiKind::Conflict`].
    pub async fn open_session(&self, id: ScaleSetId, owner: &str) -> Result<Session> {
        Session::open(self.clone(), id, owner).await
    }

    pub(crate) fn scale_sets_path(&self) -> &'static str {
        SCALE_SETS
    }

    pub(crate) fn user_agent(&self) -> &str {
        &self.inner.user_agent
    }

    pub(crate) async fn send(&self, call: &Call) -> Result<Response> {
        self.inner.http.send(call).await
    }

    /// A request to the Actions service under the admin token.
    pub(crate) async fn actions(
        &self,
        method: Method,
        path: &str,
        query: &[(&str, &str)],
        body: Option<Vec<u8>>,
    ) -> Result<Response> {
        let call = self.actions_call(method, path, query, body).await?;
        self.send(&call).await
    }

    pub(crate) async fn actions_call(
        &self,
        method: Method,
        path: &str,
        query: &[(&str, &str)],
        body: Option<Vec<u8>>,
    ) -> Result<Call> {
        let token = self.admin_token().await?;
        let url = service_url(&token.service_url, path, query)?;
        Ok(Call::new(method, url)
            .header("content-type", "application/json")
            .header("authorization", token.authorization.expose())
            .header("user-agent", self.user_agent())
            .body(body.unwrap_or_default()))
    }

    async fn admin_token(&self) -> Result<Arc<AdminToken>> {
        if let Some(token) = self.usable_admin_token() {
            return Ok(token);
        }
        let _refreshing = self.inner.refreshing.lock().await;
        if let Some(token) = self.usable_admin_token() {
            return Ok(token);
        }
        let registration = self.registration_token().await?;
        let token = Arc::new(self.exchange_registration(&registration).await?);
        *self.inner.admin.lock().expect("admin token lock") = Some(token.clone());
        Ok(token)
    }

    fn usable_admin_token(&self) -> Option<Arc<AdminToken>> {
        let held = self.inner.admin.lock().expect("admin token lock").clone()?;
        (held.expires_at > now_secs() + ADMIN_TOKEN_MARGIN.as_secs()).then_some(held)
    }

    fn app_jwt(&self) -> Result<Secret> {
        #[derive(Serialize)]
        struct Claims<'a> {
            iat: u64,
            exp: u64,
            iss: &'a str,
        }
        // GitHub allows ten minutes and some clock drift: start a minute back.
        let iat = now_secs() - 60;
        let claims = Claims {
            iat,
            exp: iat + 9 * 60,
            iss: &self.inner.client_id,
        };
        jsonwebtoken::encode(&Header::new(Algorithm::RS256), &claims, &self.inner.key)
            .map(Secret::new)
            .map_err(|e| Error::Invalid(format!("signing the App's JWT: {e}")))
    }

    fn api_url(&self, path: &str) -> Result<Url> {
        Url::parse(&join(self.inner.api_base.as_str(), path))
            .map_err(|e| Error::Invalid(format!("API URL: {e}")))
    }

    /// App JWT to installation token.
    async fn installation_token(&self) -> Result<Secret> {
        let path = format!(
            "/app/installations/{}/access_tokens",
            self.inner.installation_id
        );
        let call = Call::new(Method::POST, self.api_url(&path)?)
            .header("content-type", "application/vnd.github+json")
            .header(
                "authorization",
                format!("Bearer {}", self.app_jwt()?.expose()),
            )
            .header("user-agent", self.user_agent());
        let token: Token = self.send(&call).await?.json(201)?;
        Ok(token.token)
    }

    /// Installation token to registration token.
    async fn registration_token(&self) -> Result<Secret> {
        let installation = self.installation_token().await?;
        let path = self.inner.target.registration_token_path();
        let call = Call::new(Method::POST, self.api_url(&path)?)
            .header("content-type", "application/vnd.github.v3+json")
            .header("authorization", format!("Bearer {}", installation.expose()))
            .header("user-agent", self.user_agent());
        let registration: Token = self.send(&call).await?.json(201)?;
        Ok(registration.token)
    }

    async fn exchange_registration(&self, registration: &Secret) -> Result<AdminToken> {
        #[derive(Deserialize)]
        struct Connection {
            url: String,
            token: Secret,
        }
        let body = serde_json::json!({
            "url": self.inner.target.url(),
            "runner_event": "register",
        });
        let mut call = Call::new(Method::POST, self.api_url("/actions/runner-registration")?)
            .header("content-type", "application/json")
            .header(
                "authorization",
                format!("RemoteAuth {}", registration.expose()),
            )
            .header("user-agent", self.user_agent())
            .body(serde_json::to_vec(&body).map_err(|e| Error::Invalid(e.to_string()))?);
        call.retry_statuses = REGISTRATION_RETRIES;
        let response = self.send(&call).await?;
        // Any 2xx is success for this exchange, as in the Go client.
        if !(200..300).contains(&response.status) {
            return Err(Error::Api(Box::new(response.into_error())));
        }
        let connection: Connection = crate::wire::decode(&response.body)
            .map_err(|message| response.decode_error(message))?;
        if connection.url.is_empty() || connection.token.expose().is_empty() {
            return Err(response.decode_error("no service URL or token".into()));
        }
        let expires_at = jwt_expiry(connection.token.expose())
            .map_err(|message| response.decode_error(message))?;
        Ok(AdminToken {
            service_url: connection.url,
            authorization: Secret::new(format!("Bearer {}", connection.token.expose())),
            expires_at,
        })
    }
}

#[derive(Deserialize)]
struct WorkflowRun {
    #[serde(default)]
    status: String,
    #[serde(default)]
    event: String,
    #[serde(default)]
    head_branch: String,
}

#[derive(Deserialize)]
struct Token {
    token: Secret,
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// Reads `exp` without checking the signature: GitHub signed this for its own
/// service, and Hearth only needs to know when to ask for another.
fn jwt_expiry(token: &str) -> std::result::Result<u64, String> {
    #[derive(Deserialize)]
    struct Claims {
        exp: u64,
    }
    let payload = token.split('.').nth(1).ok_or("admin token is not a JWT")?;
    let bytes = URL_SAFE_NO_PAD
        .decode(payload)
        .map_err(|_| "admin token is not a JWT".to_string())?;
    serde_json::from_slice::<Claims>(&bytes)
        .map(|c| c.exp)
        .map_err(|_| "admin token has no expiry".to_string())
}

fn join(base: &str, path: &str) -> String {
    let base = base.trim_end_matches('/');
    if path.starts_with('/') {
        format!("{base}{path}")
    } else {
        format!("{base}/{path}")
    }
}

fn service_url(base: &str, path: &str, query: &[(&str, &str)]) -> Result<Url> {
    let mut url = Url::parse(&join(base, path))
        .map_err(|e| Error::Invalid(format!("Actions service URL: {e}")))?;
    {
        let mut pairs = url.query_pairs_mut();
        for (key, value) in query {
            pairs.append_pair(key, value);
        }
        pairs.append_pair("api-version", API_VERSION);
    }
    Ok(url)
}

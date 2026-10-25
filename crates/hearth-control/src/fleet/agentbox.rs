//! Narrow AgentBox lifecycle client. PostgreSQL must persist mutation intent
//! before calling this module. A timeout or malformed reply is uncertain,
//! never permission to retry creation. Reconcile the exact ownership name.
//!
//! Wire contract: AgentBox REST `/api/v1` and its `parseCreateBoxOpts` source.
//! Qualification must use a dedicated clean hub-local project without custody
//! seed material. AgentBox's repoUrl clone path can overlay custody before
//! create; this client deliberately accepts only registered project IDs.
use std::fmt;
use std::io::Read;
use std::path::PathBuf;
use std::time::Duration;

use reqwest::{Method, StatusCode, Url};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::{Error, Result};

const MAX_BODY: usize = 1024 * 1024;

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AgentBoxConfig {
    /// Full API base, for example `https://boxes.example/api/v1/`.
    pub base_url: String,
    pub token_file: PathBuf,
    /// Exact npm release qualified by the installation, not `latest`.
    pub pinned_version: String,
    pub provider: String,
    #[serde(default)]
    pub allow_loopback_http: bool,
    #[serde(default = "default_timeout")]
    pub request_timeout_secs: u64,
}
fn default_timeout() -> u64 {
    30
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Ownership {
    pub attempt: Uuid,
    pub epoch: i64,
}
impl Ownership {
    pub fn name(self) -> String {
        format!("hearth-{}-e{}", self.attempt.simple(), self.epoch)
    }
    pub fn validate(self) -> Result<()> {
        if self.attempt.is_nil() || self.epoch < 1 {
            return Err(Error::Invalid(
                "fleet ownership needs a nonzero attempt and positive epoch".into(),
            ));
        }
        Ok(())
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateJob {
    pub job_id: String,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Job {
    pub id: Option<String>,
    pub status: String,
    pub box_id: Option<String>,
}

/// Only identity/lifecycle fields are retained; raw provider metadata and
/// log/error strings may contain credentials and do not enter journal errors.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BoxRecord {
    pub id: String,
    pub name: Option<String>,
    pub project_id: Option<String>,
    pub provider: Option<String>,
    pub status: String,
}

impl<'de> Deserialize<'de> for BoxRecord {
    fn deserialize<D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> std::result::Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Wire {
            id: String,
            name: Option<String>,
            project_id: Option<String>,
            provider: Option<String>,
            status: Option<String>,
            state: Option<String>,
        }
        let wire = Wire::deserialize(deserializer)?;
        // Live provider probes refresh `state`; normalized `status` can still
        // describe an older persisted observation or an agent-level error.
        // Both may be present, so a serde alias would be a duplicate-field
        // error and could not express this precedence.
        let status = wire.state.or(wire.status).ok_or_else(|| {
            <D::Error as serde::de::Error>::custom(
                "AgentBox worker needs provider state or normalized status",
            )
        })?;
        Ok(Self {
            id: wire.id,
            name: wire.name,
            project_id: wire.project_id,
            provider: wire.provider,
            status,
        })
    }
}

#[derive(Clone)]
pub struct AgentBoxClient {
    config: AgentBoxConfig,
    base: Url,
    http: reqwest::Client,
    token: String,
}
impl fmt::Debug for AgentBoxClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AgentBoxClient")
            .field("provider", &self.config.provider)
            .field("pinned_version", &self.config.pinned_version)
            .finish_non_exhaustive()
    }
}

impl AgentBoxClient {
    /// Load a dedicated 0600 token file. Never read a personal AgentBox login.
    pub fn from_config(config: AgentBoxConfig) -> Result<Self> {
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        let mut file = std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(rustix::fs::OFlags::NOFOLLOW.bits() as i32)
            .open(&config.token_file)
            .map_err(|_| Error::Invalid("AgentBox token file could not be opened".into()))?;
        let meta = file
            .metadata()
            .map_err(|_| Error::Invalid("AgentBox token metadata unavailable".into()))?;
        if !meta.is_file() || meta.len() > 8192 || meta.permissions().mode() & 0o077 != 0 {
            return Err(Error::Invalid(
                "AgentBox token must be a private regular file of at most 8192 bytes".into(),
            ));
        }
        let mut token = String::new();
        file.read_to_string(&mut token)
            .map_err(|_| Error::Invalid("AgentBox token file is not UTF-8".into()))?;
        Self::with_token(config, token.trim().to_owned())
    }

    /// Also useful for injected secret stores and loopback protocol tests.
    pub fn with_token(config: AgentBoxConfig, token: String) -> Result<Self> {
        let base = Url::parse(&config.base_url)
            .map_err(|_| Error::Invalid("invalid AgentBox API URL".into()))?;
        let loopback = base.host_str().is_some_and(|host| {
            host.parse::<std::net::IpAddr>()
                .is_ok_and(|ip| ip.is_loopback())
        });
        if !(base.scheme() == "https"
            || (base.scheme() == "http" && config.allow_loopback_http && loopback))
            || !base.username().is_empty()
            || base.password().is_some()
            || base.query().is_some()
            || base.fragment().is_some()
            || base.path().trim_end_matches('/') != "/api/v1"
        {
            return Err(Error::Invalid("AgentBox requires a credential-free HTTPS /api/v1 URL; plaintext is only allowed explicitly for loopback IPs".into()));
        }
        if config.pinned_version.is_empty()
            || config.pinned_version == "latest"
            || config.pinned_version == "nightly"
            || !config
                .pinned_version
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'+'))
            || !config
                .pinned_version
                .bytes()
                .next()
                .is_some_and(|b| b.is_ascii_digit())
            || !(1..=120).contains(&config.request_timeout_secs)
        {
            return Err(Error::Invalid(
                "AgentBox needs an exact pinned release and a 1..120-second request timeout".into(),
            ));
        }
        identifier(&config.provider)?;
        if token.is_empty() || token.len() > 8192 || token.chars().any(char::is_control) {
            return Err(Error::Invalid("invalid AgentBox bearer token".into()));
        }
        crate::tls::install_provider();
        let http = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(config.request_timeout_secs))
            .build()
            .map_err(|_| Error::Internal("AgentBox HTTP client initialization failed".into()))?;
        let mut base = base;
        base.set_path("/api/v1/");
        Ok(Self {
            config,
            base,
            http,
            token,
        })
    }

    pub fn provider(&self) -> &str {
        &self.config.provider
    }

    /// Compare the running hub, not a package version remembered elsewhere.
    pub async fn qualify(&self) -> Result<()> {
        let system: Value = self.request(Method::GET, "system", None).await?;
        if system.pointer("/build/version").and_then(Value::as_str)
            != Some(self.config.pinned_version.as_str())
        {
            return Err(Error::Conflict(
                "AgentBox running build does not match the qualified pinned release".into(),
            ));
        }
        Ok(())
    }

    /// Caller persists the attempt/operation identity before this one request.
    pub async fn create(
        &self,
        project: &str,
        owner: Ownership,
        base_commit: &str,
    ) -> Result<CreateJob> {
        identifier(project)?;
        owner.validate()?;
        commit(base_commit)?;
        self.qualify().await?;
        let value = json!({
            "projectId":project,"agent":"none","provider":self.config.provider,
            "name":owner.name(),"fromBranch":base_commit,"setupWizard":false,
            "opts":{"persistent":false,"withEnv":false,"envFiles":[],"carry":[],
                "carrySkip":true,"borrowCredentials":[],"credentialSync":false,
                "resync":false,"vnc":false,"sharedDockerCache":false,"gitPushMode":"relay"}
        });
        let job: CreateJob = self.request(Method::POST, "boxes", Some(value)).await?;
        identifier(&job.job_id).map_err(|_| {
            Error::Host("AgentBox create reply is uncertain: invalid job identity".into())
        })?;
        Ok(job)
    }

    pub async fn job(&self, id: &str) -> Result<Job> {
        identifier(id)?;
        let job: Job = self
            .request(Method::GET, &format!("jobs/{id}"), None)
            .await?;
        if !matches!(
            job.status.as_str(),
            "queued" | "running" | "done" | "failed"
        ) {
            return Err(Error::Host("unknown AgentBox create-job status".into()));
        }
        if let Some(box_id) = &job.box_id {
            identifier(box_id)?;
        }
        Ok(job)
    }

    pub async fn inspect(&self, id: &str) -> Result<Option<BoxRecord>> {
        identifier(id)?;
        let Some(value) = self
            .request_optional(Method::GET, &format!("boxes/{id}"), None)
            .await?
        else {
            return Ok(None);
        };
        let record: BoxRecord = decode(value, false)?;
        identifier(&record.id)?;
        if record.id != id {
            return Err(Error::Conflict(
                "AgentBox returned a different box identity".into(),
            ));
        }
        Ok(Some(record))
    }

    /// An absent or still-pending create is not safe permission to recreate:
    /// the scheduler must also inspect its recorded job and remote uncertainty.
    pub async fn reconcile(&self, project: &str, owner: Ownership) -> Result<Option<BoxRecord>> {
        identifier(project)?;
        owner.validate()?;
        // The pinned hub resolves an exact name with `.find()`, after placing
        // synthetic job rows before real boxes. Resolve ownership ourselves so
        // a failed job cannot shadow its partially created provider resource or
        // hide genuine duplicate names.
        let name = owner.name();
        let mut matching = self
            .live_inventory()
            .await?
            .into_iter()
            .filter(|record| record.name.as_deref() == Some(name.as_str()));
        let record = matching.next();
        if matching.next().is_some() {
            return Err(Error::Conflict(
                "AgentBox ownership resolves to multiple boxes".into(),
            ));
        }
        let Some(record) = record else {
            return Ok(None);
        };
        self.require_owned(project, owner, &record)?;
        Ok(Some(record))
    }

    /// Requires the qualified in-process hub's provider-probed inventory plane.
    pub async fn inspect_owned_live(
        &self,
        project: &str,
        owner: Ownership,
        id: &str,
    ) -> Result<Option<BoxRecord>> {
        identifier(project)?;
        identifier(id)?;
        owner.validate()?;
        let mut matching = self
            .live_inventory()
            .await?
            .into_iter()
            .filter(|record| record.id == id);
        let record = matching.next();
        if matching.next().is_some() {
            return Err(Error::Conflict("duplicate live worker identity".into()));
        }
        if let Some(record) = &record {
            self.require_owned(project, owner, record)?;
        }
        Ok(record)
    }
    /// In the qualified in-process 0.33 hub, only provider resources have a
    /// non-null raw `state`. Synthetic create jobs can carry the same name AND
    /// real ID as a box, so neither identity nor normalized `status` distinguishes
    /// them. Validate the discriminator before deserialization loses it.
    async fn live_inventory(&self) -> Result<Vec<BoxRecord>> {
        // An empty inventory is an observation of absence, including during
        // recovery on a fresh runtime. Qualify the running build before that
        // observation can authorize any durable lifecycle transition.
        self.qualify().await?;
        #[derive(Deserialize)]
        struct Inventory {
            boxes: Vec<Value>,
        }
        let inventory: Inventory = self.request(Method::GET, "boxes?live=1", None).await?;
        let malformed = || Error::Host("AgentBox inventory has invalid provider state".into());
        let mut resources = Vec::new();
        for row in inventory.boxes {
            let fields = row.as_object().ok_or_else(malformed)?;
            match fields.get("state") {
                None | Some(Value::Null) => continue,
                Some(Value::String(state))
                    if matches!(
                        state.as_str(),
                        "running" | "paused" | "stopped" | "missing" | "destroyed"
                    ) => {}
                Some(_) => return Err(malformed()),
            }
            resources.push(decode(row, false)?);
        }
        Ok(resources)
    }
    pub async fn start_owned(&self, project: &str, owner: Ownership, id: &str) -> Result<()> {
        self.lifecycle(project, owner, id, "start").await
    }
    pub async fn stop_owned(&self, project: &str, owner: Ownership, id: &str) -> Result<()> {
        self.lifecycle(project, owner, id, "stop").await
    }
    /// A database-authorized durable receipt and execution shutdown must precede
    /// this call. A POST acknowledgement alone does not prove deletion: inspect
    /// again and keep cleanup pending until backend absence is established.
    pub async fn destroy_owned(&self, project: &str, owner: Ownership, id: &str) -> Result<()> {
        self.lifecycle(project, owner, id, "destroy").await
    }
    async fn lifecycle(
        &self,
        project: &str,
        owner: Ownership,
        id: &str,
        action: &str,
    ) -> Result<()> {
        identifier(project)?;
        owner.validate()?;
        let record = self.inspect(id).await?.ok_or_else(|| {
            Error::NotFound("AgentBox owned worker is absent; reconcile cleanup".into())
        })?;
        self.require_owned(project, owner, &record)?;
        self.qualify().await?;
        let _: Value = self
            .request(
                Method::POST,
                &format!("boxes/{id}/{action}"),
                Some(json!({})),
            )
            .await?;
        Ok(())
    }
    fn require_owned(&self, project: &str, owner: Ownership, record: &BoxRecord) -> Result<()> {
        identifier(&record.id)?;
        if record.id.starts_with("job:")
            || record.name.as_deref() != Some(owner.name().as_str())
            || record.project_id.as_deref() != Some(project)
            || record.provider.as_deref() != Some(self.config.provider.as_str())
        {
            return Err(Error::Conflict(
                "AgentBox worker ownership, project or provider does not match this attempt".into(),
            ));
        }
        Ok(())
    }
    async fn request<T: DeserializeOwned>(
        &self,
        method: Method,
        path: &str,
        body: Option<Value>,
    ) -> Result<T> {
        let mutation = method != Method::GET;
        let value = self
            .request_optional(method, path, body)
            .await?
            .ok_or_else(|| Error::NotFound("AgentBox resource was not found".into()))?;
        decode(value, mutation)
    }
    async fn request_optional(
        &self,
        method: Method,
        path: &str,
        body: Option<Value>,
    ) -> Result<Option<Value>> {
        let mutation = method != Method::GET;
        let uncertain = if mutation {
            "mutation outcome uncertain; reconcile before retry"
        } else {
            "read failed"
        };
        let url = self
            .base
            .join(path)
            .map_err(|_| Error::Internal("AgentBox endpoint construction failed".into()))?;
        let mut request = self.http.request(method, url).bearer_auth(&self.token);
        if let Some(body) = body {
            request = request.json(&body);
        }
        let mut response = request
            .send()
            .await
            .map_err(|_| Error::Host(format!("AgentBox {uncertain}")))?;
        let status = response.status();
        if !mutation && status == StatusCode::NOT_FOUND {
            return Ok(None);
        }
        if !status.is_success() {
            // Never include backend error bodies, URLs, headers or reqwest's
            // Display string. They can echo provider credentials or tokens.
            return Err(Error::Host(format!(
                "AgentBox HTTP {}: {uncertain}",
                status.as_u16()
            )));
        }
        if response
            .content_length()
            .is_some_and(|n| n > MAX_BODY as u64)
        {
            return Err(Error::Host(format!(
                "AgentBox response exceeds limit; {uncertain}"
            )));
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|_| Error::Host(format!("AgentBox truncated reply; {uncertain}")))?
        {
            if bytes.len().saturating_add(chunk.len()) > MAX_BODY {
                return Err(Error::Host(format!(
                    "AgentBox response exceeds limit; {uncertain}"
                )));
            }
            bytes.extend_from_slice(&chunk);
        }
        if status == StatusCode::NO_CONTENT && bytes.is_empty() {
            return Ok(Some(Value::Null));
        }
        serde_json::from_slice(&bytes)
            .map(Some)
            .map_err(|_| Error::Host(format!("AgentBox malformed reply; {uncertain}")))
    }
}
fn decode<T: DeserializeOwned>(value: Value, mutation: bool) -> Result<T> {
    serde_json::from_value(value).map_err(|_| {
        Error::Host(
            if mutation {
                "AgentBox mutation reply is uncertain; reconcile before retry"
            } else {
                "AgentBox reply does not match the qualified API"
            }
            .into(),
        )
    })
}
fn identifier(value: &str) -> Result<()> {
    if value.is_empty()
        || value.len() > 200
        || !value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b':'))
    {
        return Err(Error::Invalid(
            "invalid AgentBox resource identifier".into(),
        ));
    }
    Ok(())
}
fn commit(value: &str) -> Result<()> {
    if !matches!(value.len(), 40 | 64)
        || !value
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
    {
        return Err(Error::Invalid(
            "AgentBox fleet base must be a full immutable Git object ID".into(),
        ));
    }
    Ok(())
}

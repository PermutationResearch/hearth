//! Hearth as a PACT personal agent: operator-pinned Brands and person-owned consent.

mod device;
pub(crate) mod http;
mod keys;

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use deadpool_postgres::Pool;
use hearth_pact::{AgentCard, SendMessageRequest};
use serde::{Deserialize, Serialize};
use serde_json::json;
use uuid::Uuid;

use crate::audit::{self, Event, Outcome};
use crate::db::GenericClient;
use crate::principal::Principal;
use crate::{Error, Result};

pub use device::{Consent, StartConsent};
use keys::Keys;

/// Installation identity. The signing key lives beside `control_ed25519`.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub issuer: String,
}

/// Optional service; no background tasks, ambient credentials, or shared VM state.
#[derive(Clone)]
pub struct Gateway {
    pool: Pool,
    keys: Arc<Keys>,
    client: reqwest::Client,
    development: bool,
    issuer: String,
}

/// Operator-supplied card location and the Provider-assigned audience, verbatim.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RegisterBrand {
    pub card_url: String,
    pub audience: String,
}

/// A curated remote Brand; token credentials are never part of this projection.
#[derive(Debug, Serialize)]
pub struct Brand {
    pub id: Uuid,
    pub card_url: String,
    pub audience: String,
    pub card: AgentCard,
}

/// A remote HTTP result. Only protocol headers are relayed by the HTTP adapter.
pub struct RemoteResponse {
    pub status: axum::http::StatusCode,
    pub headers: axum::http::HeaderMap,
    pub body: Vec<u8>,
}

const MAX_RESPONSE_BYTES: usize = 1024 * 1024;

pub(super) fn invalid(error: impl std::fmt::Display) -> Error {
    Error::Invalid(format!("PACT: {error}"))
}

pub(super) fn person(who: &Principal) -> Result<Uuid> {
    who.user_id()
        .ok_or_else(|| Error::Denied("PACT requires a signed-in person".into()))
}

pub(super) async fn now(client: &impl GenericClient) -> Result<i64> {
    Ok(client
        .query_one(
            "SELECT floor(extract(epoch FROM clock_timestamp()))::bigint",
            &[],
        )
        .await?
        .get(0))
}

pub(super) fn expires(now: i64, seconds: u64) -> Result<i64> {
    let seconds = i64::try_from(seconds).map_err(|_| invalid("invalid provider lifetime"))?;
    if seconds <= 0 {
        return Err(invalid("invalid provider lifetime"));
    }
    now.checked_add(seconds)
        .ok_or_else(|| invalid("invalid provider lifetime"))
}

impl Gateway {
    /// Load an explicitly protected ES256 key; a missing or invalid key fails startup.
    pub fn from_config(pool: Pool, config: &Config, key: &Path) -> Result<Self> {
        let keys = Keys::from_pem_file(&config.issuer, key)?;
        let issuer = url::Url::parse(&config.issuer).map_err(invalid)?;
        let development = issuer.scheme() == "http";
        crate::tls::install_provider();
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(5))
            .timeout(Duration::from_secs(20))
            .build()
            .map_err(|_| Error::Internal("PACT HTTP client setup failed".into()))?;
        Ok(Self {
            pool,
            keys: Arc::new(keys),
            client,
            development,
            issuer: config.issuer.clone(),
        })
    }

    /// Public signing keys only; private JWK components are never constructed.
    pub fn jwks(&self) -> &jsonwebtoken::jwk::JwkSet {
        self.keys.jwks()
    }

    fn endpoint(&self, value: &str) -> Result<url::Url> {
        let url = url::Url::parse(value).map_err(|_| invalid("invalid endpoint URL"))?;
        let local = match url.host() {
            Some(url::Host::Domain("localhost")) => true,
            Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
            Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
            _ => false,
        };
        if !(url.scheme() == "https" || self.development && url.scheme() == "http" && local)
            || url.host_str().is_none()
            || !url.username().is_empty()
            || url.password().is_some()
            || url.fragment().is_some()
        {
            return Err(invalid(
                "endpoints require HTTPS (loopback HTTP only with a loopback issuer)",
            ));
        }
        Ok(url)
    }

    async fn fetch(&self, request: reqwest::RequestBuilder) -> Result<RemoteResponse> {
        let mut response = request.send().await.map_err(|error| {
            Error::Host(
                if error.is_timeout() {
                    "PACT provider request timed out"
                } else {
                    "PACT provider request failed"
                }
                .into(),
            )
        })?;
        let status = response.status();
        let headers = response.headers().clone();
        if response
            .content_length()
            .is_some_and(|length| length > MAX_RESPONSE_BYTES as u64)
        {
            return Err(Error::Host("PACT provider response exceeds 1 MiB".into()));
        }
        let mut body = Vec::new();
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|_| Error::Host("PACT provider response failed".into()))?
        {
            if body.len() + chunk.len() > MAX_RESPONSE_BYTES {
                return Err(Error::Host("PACT provider response exceeds 1 MiB".into()));
            }
            body.extend_from_slice(&chunk);
        }
        Ok(RemoteResponse {
            status,
            headers,
            body,
        })
    }

    /// Pin a card and its endpoints. Only an instance administrator can register egress.
    pub async fn register(&self, who: &Principal, request: RegisterBrand) -> Result<Brand> {
        if !matches!(
            who,
            Principal::LocalAdmin
                | Principal::User {
                    instance_admin: true,
                    ..
                }
        ) {
            return Err(Error::Denied(
                "only instance administrators register PACT Brands".into(),
            ));
        }
        if request.audience.trim().is_empty() || request.audience.len() > 4096 {
            return Err(invalid("Provider-assigned audience is required"));
        }
        let url = self.endpoint(&request.card_url)?;
        // Redirects are deliberately refused: register the final card URL supplied by the Brand.
        let response = self.fetch(self.client.get(url)).await?;
        if !response.status.is_success() {
            return Err(Error::Host(
                "PACT Agent Card fetch failed; use its final URL".into(),
            ));
        }
        let card: AgentCard =
            serde_json::from_slice(&response.body).map_err(|_| invalid("invalid Agent Card"))?;
        card.validate_identity().map_err(invalid)?;
        self.endpoint(card.interface_url().map_err(invalid)?)?;
        if let Ok(flow) = card.device_flow() {
            self.endpoint(&flow.device_authorization_url)?;
            self.endpoint(&flow.token_url)?;
        }
        let brand = Brand {
            id: Uuid::new_v4(),
            card_url: request.card_url,
            audience: request.audience,
            card,
        };
        let mut client = self.pool.get().await?;
        let tx = client.transaction().await?;
        tx.execute(
            "INSERT INTO pact_brands(id,card_url,audience,card) VALUES($1,$2,$3,$4)",
            &[
                &brand.id,
                &brand.card_url,
                &brand.audience,
                &serde_json::to_value(&brand.card)?,
            ],
        )
        .await?;
        audit(&tx, who, "pact.brand.register", brand.id, None).await?;
        tx.commit().await?;
        Ok(brand)
    }

    /// List enabled, operator-curated Brands for signed-in people.
    pub async fn brands(&self, who: &Principal) -> Result<Vec<Brand>> {
        person(who)?;
        let client = self.pool.get().await?;
        client.query("SELECT id,card_url,audience,card FROM pact_brands WHERE enabled ORDER BY created_at,id", &[]).await?
            .into_iter().map(brand_row).collect()
    }

    async fn brand(&self, client: &impl GenericClient, id: Uuid) -> Result<Brand> {
        let row = client
            .query_opt(
                "SELECT id,card_url,audience,card FROM pact_brands WHERE id=$1 AND enabled",
                &[&id],
            )
            .await?
            .ok_or_else(|| Error::NotFound("PACT Brand".into()))?;
        brand_row(row)
    }

    /// Relay a person-bound message, optionally using that person's granted delegation.
    /// Message ids and context ids are preserved so the Provider owns retry semantics.
    pub async fn send(
        &self,
        who: &Principal,
        brand: Uuid,
        request: SendMessageRequest,
        delegation: Option<Uuid>,
    ) -> Result<RemoteResponse> {
        let person = person(who)?;
        request.message.validate_user_text().map_err(invalid)?;
        let client = self.pool.get().await?;
        let brand = self.brand(&*client, brand).await?;
        let mut endpoint = self.endpoint(brand.card.interface_url().map_err(invalid)?)?;
        endpoint.set_path(&format!(
            "{}/message:send",
            endpoint.path().trim_end_matches('/')
        ));
        let token = self.keys.token(person, &brand.audience)?;
        let mut outgoing = self
            .client
            .post(endpoint)
            .bearer_auth(token)
            .header("A2A-Version", "1.0")
            .json(&request);
        if let Some(id) = delegation {
            let access = self.access(&*client, person, brand.id, id).await?;
            outgoing = outgoing.header("X-A2A-User-Delegation", format!("Bearer {access}"));
        }
        let result = self.fetch(outgoing).await?;
        if let Err(error) = audit(&*client, who, "pact.message.send", brand.id, delegation).await {
            eprintln!("hearth-control: PACT message audit failed after provider response: {error}");
            return Err(Error::Host(
                "The PACT provider responded, but the audit could not be recorded. The message may have taken effect; reconcile using the original message and context IDs before retrying.".into(),
            ));
        }
        Ok(result)
    }
}

fn brand_row(row: tokio_postgres::Row) -> Result<Brand> {
    Ok(Brand {
        id: row.get(0),
        card_url: row.get(1),
        audience: row.get(2),
        card: serde_json::from_value(row.get(3))?,
    })
}

pub(super) async fn audit(
    client: &impl GenericClient,
    who: &Principal,
    action: &str,
    brand: Uuid,
    consent: Option<Uuid>,
) -> Result<()> {
    audit::record(
        client,
        Event {
            actor: who,
            action,
            outcome: Outcome::Ok,
            team: None,
            machine: None,
            host: None,
            detail: json!({"brand":brand,"consent":consent}),
        },
    )
    .await
}

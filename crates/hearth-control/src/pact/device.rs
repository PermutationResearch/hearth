//! Awaitable OAuth device consent, with encrypted person-and-Brand-bound state.

use hearth_pact::{
    DeviceAuthorizationRequest, DeviceAuthorizationResponse, DeviceTokenRequest, OAuthError,
    TokenResponse,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

use super::{Gateway, audit, expires, invalid, now, person};
use crate::db::GenericClient;
use crate::principal::Principal;
use crate::{Error, Result};

/// Brand-defined scopes to show on the Brand's own login and consent page.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StartConsent {
    pub scopes: Vec<String>,
}

/// Safe consent projection. It contains no device, access, or refresh credential.
#[derive(Debug, Serialize)]
pub struct Consent {
    pub id: Uuid,
    pub brand_id: Uuid,
    pub state: String,
    pub requested_scopes: Vec<String>,
    pub granted_scopes: Vec<String>,
    pub expires_at: i64,
    pub interval_secs: i64,
    pub next_poll_at: i64,
    pub authorization: Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub oauth_error: Option<String>,
}

// These values only cross the database boundary after authenticated encryption.
#[derive(Serialize, Deserialize)]
enum Credential {
    Pending {
        device_code: String,
    },
    Granted {
        access_token: String,
        refresh_token: Option<String>,
    },
}

const COLUMNS: &str = "id,brand_id,state,requested_scopes,granted_scopes,expires_at,interval_secs,next_poll_at,authorization_info";

fn consent(row: &tokio_postgres::Row) -> Consent {
    Consent {
        id: row.get(0),
        brand_id: row.get(1),
        state: row.get(2),
        requested_scopes: row.get(3),
        granted_scopes: row.get(4),
        expires_at: row.get(5),
        interval_secs: row.get(6),
        next_poll_at: row.get(7),
        authorization: row.get(8),
        oauth_error: None,
    }
}

impl Gateway {
    /// Start login at the Brand. Hearth never loads or proxies its login page.
    pub async fn start(
        &self,
        who: &Principal,
        brand: Uuid,
        request: StartConsent,
    ) -> Result<Consent> {
        let person = person(who)?;
        let mut client = self.pool.get().await?;
        let brand = self.brand(&*client, brand).await?;
        let flow = brand.card.device_flow().map_err(invalid)?;
        flow.validate_scopes(&request.scopes).map_err(invalid)?;
        let endpoint = self.endpoint(&flow.device_authorization_url)?;
        let form = DeviceAuthorizationRequest {
            client_id: self.issuer.clone(),
            scope: request.scopes.join(" "),
        };
        let response = self
            .fetch(
                self.client
                    .post(endpoint)
                    .bearer_auth(self.keys.token(person, &brand.audience)?)
                    .form(&form),
            )
            .await?;
        if !response.status.is_success() {
            return Err(Error::Host("PACT device authorization refused".into()));
        }
        let response: DeviceAuthorizationResponse = serde_json::from_slice(&response.body)
            .map_err(|_| Error::Host("invalid PACT device authorization response".into()))?;
        self.endpoint(&response.verification_uri)?;
        // RFC 8628 permits omitting the complete link; the user then enters user_code.
        if let Some(link) = &response.verification_uri_complete {
            self.endpoint(link)?;
        }
        if response.device_code.is_empty() || response.user_code.trim().is_empty() {
            return Err(Error::Host(
                "invalid PACT device authorization response".into(),
            ));
        }
        let interval = i64::try_from(response.interval.max(1))
            .map_err(|_| invalid("invalid polling interval"))?;
        let tx = client.transaction().await?;
        let time = now(&tx).await?;
        let expiry = expires(time, response.expires_in)?;
        let next = time
            .checked_add(interval)
            .ok_or_else(|| invalid("invalid polling interval"))?;
        let id = Uuid::new_v4();
        let credential = self.keys.seal(
            person,
            brand.id,
            &serde_json::to_vec(&Credential::Pending {
                device_code: response.device_code,
            })?,
        )?;
        let authorization = json!({"user_code":response.user_code,"verification_uri":response.verification_uri,"verification_uri_complete":response.verification_uri_complete});
        tx.execute("INSERT INTO pact_device_codes(id,person_id,brand_id,requested_scopes,state,credential,authorization_info,expires_at,interval_secs,next_poll_at) VALUES($1,$2,$3,$4,'pending',$5,$6,$7,$8,$9)", &[&id,&person,&brand.id,&request.scopes,&credential,&authorization,&expiry,&interval,&next]).await?;
        audit(&tx, who, "pact.consent.start", brand.id, Some(id)).await?;
        tx.commit().await?;
        Ok(Consent {
            id,
            brand_id: brand.id,
            state: "pending".into(),
            requested_scopes: request.scopes,
            granted_scopes: vec![],
            expires_at: expiry,
            interval_secs: interval,
            next_poll_at: next,
            authorization,
            oauth_error: None,
        })
    }

    /// List a person's durable consent status without credentials.
    pub async fn consents(&self, who: &Principal) -> Result<Vec<Consent>> {
        let person = person(who)?;
        let client = self.pool.get().await?;
        Ok(client.query(&format!("SELECT {COLUMNS} FROM pact_device_codes WHERE person_id=$1 ORDER BY created_at,id"), &[&person]).await?.iter().map(consent).collect())
    }

    /// Poll once after the advertised interval. The row lock serializes token consumption.
    /// The caller awaits all work; no polling task survives the request.
    pub async fn poll(&self, who: &Principal, id: Uuid) -> Result<Consent> {
        self.exchange(who, id, false).await
    }

    /// Refresh explicitly; the result cannot expand the previously approved scopes.
    pub async fn refresh(&self, who: &Principal, id: Uuid) -> Result<Consent> {
        self.exchange(who, id, true).await
    }

    async fn exchange(&self, who: &Principal, id: Uuid, refresh: bool) -> Result<Consent> {
        let person = person(who)?;
        let mut client = self.pool.get().await?;
        let tx = client.transaction().await?;
        let row = tx.query_opt(&format!("SELECT {COLUMNS},credential FROM pact_device_codes WHERE id=$1 AND person_id=$2 FOR UPDATE"), &[&id,&person]).await?
            .ok_or_else(|| Error::NotFound("PACT consent".into()))?;
        let mut current = consent(&row);
        let time = now(&tx).await?;
        if !refresh && current.state != "pending" {
            return Ok(current);
        }
        if refresh && current.state != "granted" {
            return Err(invalid("only granted consent can refresh"));
        }
        if !refresh && time >= current.expires_at {
            finish(&tx, id, "expired").await?;
            current.state = "expired".into();
            tx.commit().await?;
            return Ok(current);
        }
        if time < current.next_poll_at {
            return Err(Error::Conflict(format!(
                "PACT: retry after {} seconds",
                current.next_poll_at - time
            )));
        }
        let brand = self.brand(&tx, current.brand_id).await?;
        let flow = brand.card.device_flow().map_err(invalid)?;
        let encrypted: Vec<u8> = row.get(9);
        let credential: Credential =
            serde_json::from_slice(&self.keys.open(person, brand.id, &encrypted)?)?;
        let form = match (refresh, credential) {
            (false, Credential::Pending { device_code }) => {
                serde_json::to_value(DeviceTokenRequest {
                    grant_type: "urn:ietf:params:oauth:grant-type:device_code".into(),
                    device_code,
                    client_id: self.issuer.clone(),
                })?
            }
            (
                true,
                Credential::Granted {
                    refresh_token: Some(token),
                    ..
                },
            ) => {
                json!({"grant_type":"refresh_token","refresh_token":token,"client_id":self.issuer.clone()})
            }
            _ => {
                return Err(invalid(
                    "consent has no usable credential; start login again",
                ));
            }
        };
        let response = self
            .fetch(
                self.client
                    .post(self.endpoint(&flow.token_url)?)
                    .bearer_auth(self.keys.token(person, &brand.audience)?)
                    .form(&form),
            )
            .await;
        // Start the next delay after completion, including a slow timeout.
        let time = now(&tx).await?;
        current.next_poll_at = time
            .checked_add(current.interval_secs)
            .ok_or_else(|| invalid("invalid polling interval"))?;
        // A failed network call still counts as a poll. Persist its interval before returning.
        tx.execute(
            "UPDATE pact_device_codes SET next_poll_at=$2 WHERE id=$1",
            &[&id, &current.next_poll_at],
        )
        .await?;
        let response = match response {
            Ok(response) => response,
            Err(error) => {
                // RFC 8628: a transport failure lowers polling frequency. A fixed
                // increase also covers connect/timeout errors without leaking URLs.
                current.interval_secs = current.interval_secs.saturating_add(5);
                current.next_poll_at = time.saturating_add(current.interval_secs);
                tx.execute(
                    "UPDATE pact_device_codes SET interval_secs=$2,next_poll_at=$3 WHERE id=$1",
                    &[&id, &current.interval_secs, &current.next_poll_at],
                )
                .await?;
                tx.commit().await?;
                return Err(error);
            }
        };
        let processed: Result<()> = async {
            if response.status.is_success() {
                let token: TokenResponse = serde_json::from_slice(&response.body)
                    .map_err(|_| Error::Host("invalid PACT token response".into()))?;
                let granted: Vec<String> = token.scope.split_whitespace().map(str::to_owned).collect();
                let allowed = if refresh {
                    &current.granted_scopes
                } else {
                    &current.requested_scopes
                };
                if !token.token_type.eq_ignore_ascii_case("Bearer")
                    || token.access_token.is_empty()
                    || granted.iter().any(|scope| !allowed.contains(scope))
                {
                    return Err(Error::Host(
                        "PACT token response changed the approved scope contract".into(),
                    ));
                }
                current.expires_at = expires(time, token.expires_in)?;
                let previous_refresh = if refresh {
                    let previous: Credential =
                        serde_json::from_slice(&self.keys.open(person, brand.id, &encrypted)?)?;
                    match previous {
                        Credential::Granted { refresh_token, .. } => refresh_token,
                        _ => None,
                    }
                } else {
                    None
                };
                let credential = self.keys.seal(
                    person,
                    brand.id,
                    &serde_json::to_vec(&Credential::Granted {
                        access_token: token.access_token,
                        refresh_token: token.refresh_token.or(previous_refresh),
                    })?,
                )?;
                tx.execute("UPDATE pact_device_codes SET state='granted',credential=$2,granted_scopes=$3,expires_at=$4 WHERE id=$1", &[&id,&credential,&granted,&current.expires_at]).await?;
                current.state = "granted".into();
                current.granted_scopes = granted;
                audit(
                    &tx,
                    who,
                    if refresh {
                        "pact.consent.refresh"
                    } else {
                        "pact.consent.grant"
                    },
                    brand.id,
                    Some(id),
                )
                .await?;
            } else {
                let error: OAuthError = serde_json::from_slice(&response.body)
                    .map_err(|_| Error::Host("PACT token endpoint refused the request".into()))?;
                match error.error.as_str() {
                    "authorization_pending" if !refresh => {}
                    "slow_down" if !refresh => {
                        current.interval_secs = current
                            .interval_secs
                            .checked_add(5)
                            .ok_or_else(|| invalid("invalid polling interval"))?;
                        current.next_poll_at = time
                            .checked_add(current.interval_secs)
                            .ok_or_else(|| invalid("invalid polling interval"))?;
                        tx.execute(
                            "UPDATE pact_device_codes SET interval_secs=$2,next_poll_at=$3 WHERE id=$1",
                            &[&id, &current.interval_secs, &current.next_poll_at],
                        )
                        .await?;
                    }
                    "access_denied" | "expired_token" | "invalid_grant" => {
                        current.state = if error.error == "access_denied" {
                            "denied"
                        } else {
                            "expired"
                        }
                        .into();
                        finish(&tx, id, &current.state).await?;
                    }
                    _ => {
                        // Only authorization_pending and slow_down permit polling again.
                        if !refresh {finish(&tx,id,"denied").await?;}
                        return Err(Error::Host("PACT token endpoint refused the request".into()));
                    },
                }
                current.oauth_error = Some(error.error);
            }
            Ok(())
        }.await;
        tx.commit().await?;
        processed?;
        Ok(current)
    }

    pub(super) async fn access(
        &self,
        client: &impl GenericClient,
        person: Uuid,
        brand: Uuid,
        id: Uuid,
    ) -> Result<String> {
        let row = client.query_opt("SELECT credential,expires_at FROM pact_device_codes WHERE id=$1 AND person_id=$2 AND brand_id=$3 AND state='granted'", &[&id,&person,&brand]).await?
            .ok_or_else(|| Error::NotFound("PACT delegation".into()))?;
        if now(client).await? >= row.get::<_, i64>(1) {
            return Err(Error::Conflict(
                "PACT delegation expired; refresh or repeat consent".into(),
            ));
        }
        let encrypted: Vec<u8> = row.get(0);
        match serde_json::from_slice(&self.keys.open(person, brand, &encrypted)?)? {
            Credential::Granted { access_token, .. } => Ok(access_token),
            Credential::Pending { .. } => {
                Err(Error::Internal("invalid PACT credential state".into()))
            }
        }
    }

    /// Forget local credentials. Provider-side revocation remains with the Brand.
    pub async fn forget(&self, who: &Principal, id: Uuid) -> Result<()> {
        let person = person(who)?;
        let mut client = self.pool.get().await?;
        let tx = client.transaction().await?;
        let row = tx.query_opt("UPDATE pact_device_codes SET state='denied',credential=NULL WHERE id=$1 AND person_id=$2 RETURNING brand_id", &[&id,&person]).await?
            .ok_or_else(|| Error::NotFound("PACT consent".into()))?;
        audit(&tx, who, "pact.consent.forget", row.get(0), Some(id)).await?;
        tx.commit().await?;
        Ok(())
    }
}

async fn finish(client: &impl GenericClient, id: Uuid, state: &str) -> Result<()> {
    client
        .execute(
            "UPDATE pact_device_codes SET state=$2,credential=NULL WHERE id=$1",
            &[&id, &state],
        )
        .await?;
    Ok(())
}

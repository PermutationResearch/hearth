//! Experimental enterprise-managed MCP exchange and inbound verification.
//! The outgoing gateway is not wired and server startup remains blocked until
//! provider and authority qualification.

use std::time::Duration;

use jsonwebtoken::{Algorithm, DecodingKey, Validation, decode};
use reqwest::Client;
use serde::Deserialize;
use url::Url;

use crate::{Error, Result};

const TOKEN_EXCHANGE: &str = "urn:ietf:params:oauth:grant-type:token-exchange";
const ID_TOKEN: &str = "urn:ietf:params:oauth:token-type:id_token";
const ID_JAG: &str = "urn:ietf:params:oauth:token-type:id-jag";
const JWT_BEARER: &str = "urn:ietf:params:oauth:grant-type:jwt-bearer";

/// Confidential client credentials. The secret must never appear in logs.
pub struct ClientCredentials {
    id: String,
    secret: String,
}

impl ClientCredentials {
    pub fn new(id: String, secret: String) -> Result<Self> {
        if id.is_empty() || secret.is_empty() {
            return Err(Error::Invalid(
                "MCP client credentials must not be empty".into(),
            ));
        }
        Ok(Self { id, secret })
    }
}

/// An upstream bearer credential, held only by the control plane.
pub struct AccessToken {
    token: String,
    expires_in: Duration,
    scope: Option<String>,
}

impl AccessToken {
    pub fn token(&self) -> &str {
        &self.token
    }
    pub fn expires_in(&self) -> Duration {
        self.expires_in
    }
    pub fn scope(&self) -> Option<&str> {
        self.scope.as_deref()
    }
}

/// Explicit, operator-supplied endpoints; no endpoint comes from the guest.
pub struct EnterpriseExchange {
    http: Client,
    idp_endpoint: Url,
    resource_endpoint: Url,
}

#[derive(Deserialize)]
struct JagReply {
    access_token: String,
    issued_token_type: String,
    token_type: String,
    scope: Option<String>,
}

#[derive(Deserialize)]
struct AccessReply {
    access_token: String,
    token_type: String,
    expires_in: u64,
    scope: Option<String>,
}

mod server;
pub use server::{EnterpriseMcpServer, ServerConfig};

/// Identity established by a trusted authorization server. This is not an
/// authorization decision and must be mapped to an existing Hearth principal.
#[derive(Debug, PartialEq, Eq)]
pub struct InboundIdentity {
    pub identity_issuer: String,
    pub subject: String,
}

/// Validates a signed MCP access token against an operator-pinned issuer,
/// resource and identity provider. Its output grants no Hearth permissions.
pub struct InboundVerifier {
    key: DecodingKey,
    algorithm: Algorithm,
    authorization_issuer: String,
    identity_issuer: String,
    resource: String,
    profile: InboundProfile,
}

#[derive(Clone, Copy)]
enum InboundProfile {
    AssertionIssuer,
    AuthPlaneFederated,
}

#[derive(Deserialize)]
struct InboundClaims {
    sub: String,
    exp: u64,
    iat: Option<u64>,
    assertion_iss: Option<String>,
    act: Option<InboundActor>,
    scope: String,
}

#[derive(Deserialize)]
struct InboundActor {
    sub: String,
}

impl InboundVerifier {
    pub fn new(
        key: DecodingKey,
        algorithm: Algorithm,
        authorization_issuer: String,
        identity_issuer: String,
        resource: String,
    ) -> Result<Self> {
        for value in [&authorization_issuer, &identity_issuer, &resource] {
            let url = Url::parse(value)
                .map_err(|_| Error::Invalid("invalid enterprise MCP trust URL".into()))?;
            check_endpoint(&url)?;
        }
        Ok(Self {
            key,
            algorithm,
            authorization_issuer,
            identity_issuer,
            resource,
            profile: InboundProfile::AssertionIssuer,
        })
    }

    /// Verify AuthPlane's federated `sub` and `act.sub` identity profile.
    /// Explicit AuthPlane local-user mappings use a different subject form
    /// and are refused until that mapping is separately configured.
    pub fn new_authplane(
        key: DecodingKey,
        algorithm: Algorithm,
        authorization_issuer: String,
        identity_issuer: String,
        resource: String,
    ) -> Result<Self> {
        let mut verifier = Self::new(
            key,
            algorithm,
            authorization_issuer,
            identity_issuer,
            resource,
        )?;
        verifier.profile = InboundProfile::AuthPlaneFederated;
        Ok(verifier)
    }

    pub fn verify(&self, token: &str, required_scope: &str) -> Result<InboundIdentity> {
        self.verify_claims(token, required_scope)
            .map(|(identity, _, _)| identity)
    }

    fn verify_claims(
        &self,
        token: &str,
        required_scope: &str,
    ) -> Result<(InboundIdentity, Option<u64>, u64)> {
        if required_scope.is_empty() || required_scope.split_ascii_whitespace().count() != 1 {
            return Err(Error::Invalid("a single MCP scope is required".into()));
        }
        let mut validation = Validation::new(self.algorithm);
        validation.leeway = 0;
        validation.validate_nbf = true;
        validation.set_issuer(&[&self.authorization_issuer]);
        validation.set_audience(&[&self.resource]);
        validation.set_required_spec_claims(&["exp", "iss", "aud", "sub"]);
        let claims = decode::<InboundClaims>(token, &self.key, &validation)
            .map_err(|_| Error::Denied("MCP access token rejected".into()))?
            .claims;
        let subject = match self.profile {
            InboundProfile::AssertionIssuer
                if claims.assertion_iss.as_deref() == Some(self.identity_issuer.as_str()) =>
            {
                Some(claims.sub.as_str())
            }
            InboundProfile::AuthPlaneFederated
                if claims.act.as_ref().map(|actor| actor.sub.as_str())
                    == Some(self.identity_issuer.as_str())
                    && claims
                        .assertion_iss
                        .as_deref()
                        .is_none_or(|issuer| issuer == self.identity_issuer) =>
            {
                claims
                    .sub
                    .strip_prefix(&format!("{}:", self.identity_issuer))
            }
            _ => None,
        };
        let Some(subject) = subject.filter(|subject| !subject.is_empty()) else {
            return Err(Error::Denied("MCP access token rejected".into()));
        };
        if !claims
            .scope
            .split_ascii_whitespace()
            .any(|scope| scope == required_scope)
        {
            return Err(Error::Denied("MCP access token rejected".into()));
        }
        Ok((
            InboundIdentity {
                identity_issuer: self.identity_issuer.clone(),
                subject: subject.to_owned(),
            },
            claims.iat,
            claims.exp,
        ))
    }
}

impl EnterpriseExchange {
    pub fn new(idp_endpoint: Url, resource_endpoint: Url) -> Result<Self> {
        check_endpoint(&idp_endpoint)?;
        check_endpoint(&resource_endpoint)?;
        crate::tls::install_provider();
        let http = Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .timeout(Duration::from_secs(15))
            .build()
            .map_err(|_| Error::Internal("MCP exchange client initialization failed".into()))?;
        Ok(Self {
            http,
            idp_endpoint,
            resource_endpoint,
        })
    }

    /// Exchange one identity assertion and immediately redeem the resulting
    /// ID-JAG. This does not grant authority to execute an MCP call.
    pub async fn exchange(
        &self,
        identity_assertion: &str,
        idp_client: &ClientCredentials,
        resource_client: &ClientCredentials,
        authorization_server_issuer: &str,
        resource: &str,
        scope: &str,
    ) -> Result<AccessToken> {
        if identity_assertion.is_empty()
            || authorization_server_issuer.is_empty()
            || resource.is_empty()
        {
            return Err(Error::Invalid(
                "MCP exchange requires an assertion, audience, and resource".into(),
            ));
        }
        let jag = self
            .http
            .post(self.idp_endpoint.clone())
            .basic_auth(&idp_client.id, Some(&idp_client.secret))
            .form(&[
                ("grant_type", TOKEN_EXCHANGE),
                ("subject_token_type", ID_TOKEN),
                ("subject_token", identity_assertion),
                ("requested_token_type", ID_JAG),
                ("audience", authorization_server_issuer),
                ("resource", resource),
                ("scope", scope),
            ])
            .send()
            .await
            .map_err(|_| Error::Host("MCP identity exchange failed".into()))?;
        if !jag.status().is_success() {
            return Err(Error::Denied("MCP identity exchange refused".into()));
        }
        let jag: JagReply = jag
            .json()
            .await
            .map_err(|_| Error::Denied("invalid MCP identity exchange response".into()))?;
        if jag.access_token.is_empty() || jag.issued_token_type != ID_JAG || jag.token_type != "N_A"
        {
            return Err(Error::Denied(
                "invalid MCP identity exchange response".into(),
            ));
        }
        let granted_scope = jag.scope.as_deref().unwrap_or(scope);
        if !scope_is_subset(granted_scope, scope) {
            return Err(Error::Denied("MCP identity exchange expanded scope".into()));
        }
        let response = self
            .http
            .post(self.resource_endpoint.clone())
            .basic_auth(&resource_client.id, Some(&resource_client.secret))
            .form(&[
                ("grant_type", JWT_BEARER),
                ("assertion", jag.access_token.as_str()),
                ("resource", resource),
                ("scope", granted_scope),
            ])
            .send()
            .await
            .map_err(|_| Error::Host("MCP resource token exchange failed".into()))?;
        if !response.status().is_success() {
            return Err(Error::Denied("MCP resource token exchange refused".into()));
        }
        let response: AccessReply = response
            .json()
            .await
            .map_err(|_| Error::Denied("invalid MCP resource token response".into()))?;
        if response.access_token.is_empty()
            || !response.token_type.eq_ignore_ascii_case("bearer")
            || response.expires_in == 0
        {
            return Err(Error::Denied("invalid MCP resource token response".into()));
        }
        if response
            .scope
            .as_deref()
            .is_some_and(|granted| !scope_is_subset(granted, granted_scope))
        {
            return Err(Error::Denied(
                "MCP resource token exchange expanded scope".into(),
            ));
        }
        Ok(AccessToken {
            token: response.access_token,
            expires_in: Duration::from_secs(response.expires_in),
            scope: response.scope,
        })
    }
}

fn scope_is_subset(granted: &str, requested: &str) -> bool {
    granted.split_ascii_whitespace().all(|item| {
        requested
            .split_ascii_whitespace()
            .any(|scope| scope == item)
    })
}

fn check_endpoint(endpoint: &Url) -> Result<()> {
    let secure = endpoint.scheme() == "https";
    #[cfg(test)]
    let secure = secure
        || (endpoint.scheme() == "http"
            && endpoint
                .host_str()
                .is_some_and(|h| h == "127.0.0.1" || h == "::1"));
    if !secure
        || endpoint.host_str().is_none()
        || !endpoint.username().is_empty()
        || endpoint.password().is_some()
        || endpoint.fragment().is_some()
    {
        return Err(Error::Invalid(
            "MCP token endpoint must be a credential-free HTTPS URL".into(),
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::thread;

    fn server(
        replies: Vec<(&'static str, &'static str)>,
    ) -> (Url, thread::JoinHandle<Vec<String>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let endpoint =
            Url::parse(&format!("http://{}/token", listener.local_addr().unwrap())).unwrap();
        let worker = thread::spawn(move || {
            let mut requests = Vec::new();
            for (status, body) in replies {
                let deadline = std::time::Instant::now() + Duration::from_secs(2);
                let (mut stream, _) = loop {
                    match listener.accept() {
                        Ok(connection) => break connection,
                        Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                            if std::time::Instant::now() >= deadline {
                                return requests;
                            }
                            thread::sleep(Duration::from_millis(5));
                        }
                        Err(error) => panic!("accept failed: {error}"),
                    }
                };
                stream
                    .set_read_timeout(Some(Duration::from_secs(5)))
                    .unwrap();
                let mut data = Vec::new();
                loop {
                    let mut buf = [0; 4096];
                    let n = stream.read(&mut buf).unwrap();
                    assert!(n > 0, "connection closed before request completed");
                    data.extend_from_slice(&buf[..n]);
                    if let Some(end) = data.windows(4).position(|w| w == b"\r\n\r\n") {
                        let headers = String::from_utf8_lossy(&data[..end]);
                        let len: usize = headers
                            .lines()
                            .find_map(|line| {
                                let (name, value) = line.split_once(':')?;
                                name.eq_ignore_ascii_case("content-length")
                                    .then(|| value.trim().parse().unwrap())
                            })
                            .unwrap();
                        if data.len() >= end + 4 + len {
                            break;
                        }
                    }
                }
                requests.push(String::from_utf8(data).unwrap());
                write!(stream, "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
            }
            requests
        });
        (endpoint, worker)
    }

    fn creds() -> ClientCredentials {
        ClientCredentials::new("client".into(), "secret".into()).unwrap()
    }

    #[tokio::test]
    async fn empty_identity_provider_scope_never_reaches_resource_server() {
        let (idp, idp_worker) = server(vec![(
            "200 OK",
            r#"{"access_token":"jag-test","issued_token_type":"urn:ietf:params:oauth:token-type:id-jag","token_type":"N_A","scope":""}"#,
        )]);
        let (resource, resource_worker) = server(vec![(
            "200 OK",
            r#"{"access_token":"default-access","token_type":"Bearer","expires_in":300}"#,
        )]);
        let exchange = EnterpriseExchange::new(idp, resource).unwrap();
        let result = exchange
            .exchange(
                "identity",
                &creds(),
                &creds(),
                "https://as.example/",
                "https://mcp.example/",
                "read",
            )
            .await;
        let idp_requests = idp_worker.join().unwrap();
        let resource_requests = resource_worker.join().unwrap();
        assert!(
            result.is_err(),
            "an empty grant must not authorize a resource exchange"
        );
        assert_eq!(idp_requests.len(), 1);
        assert!(
            resource_requests.is_empty(),
            "an empty scope could trigger the resource server's default scope"
        );
    }

    #[tokio::test]
    async fn empty_requested_scope_is_refused_before_contacting_the_idp() {
        let (idp, worker) = server(vec![(
            "200 OK",
            r#"{"access_token":"jag-test","issued_token_type":"urn:ietf:params:oauth:token-type:id-jag","token_type":"N_A","scope":""}"#,
        )]);
        let exchange = EnterpriseExchange::new(idp.clone(), idp).unwrap();
        let result = exchange
            .exchange(
                "identity",
                &creds(),
                &creds(),
                "https://as.example/",
                "https://mcp.example/",
                " ",
            )
            .await;
        let requests = worker.join().unwrap();
        assert!(
            result.is_err(),
            "an empty requested scope must not fall back to provider defaults"
        );
        assert!(
            requests.is_empty(),
            "invalid input must be rejected before contacting the IdP"
        );
    }

    #[tokio::test]
    async fn empty_scope_in_resource_response_is_not_accepted() {
        let (endpoint, worker) = server(vec![
            (
                "200 OK",
                r#"{"access_token":"jag-test","issued_token_type":"urn:ietf:params:oauth:token-type:id-jag","token_type":"N_A","scope":"read"}"#,
            ),
            (
                "200 OK",
                r#"{"access_token":"access-test","token_type":"Bearer","expires_in":300,"scope":""}"#,
            ),
        ]);
        let exchange = EnterpriseExchange::new(endpoint.clone(), endpoint).unwrap();
        let result = exchange
            .exchange(
                "identity",
                &creds(),
                &creds(),
                "https://as.example/",
                "https://mcp.example/",
                "read",
            )
            .await;
        let requests = worker.join().unwrap();
        assert!(
            result.is_err(),
            "an empty resource scope must not be accepted as a valid grant"
        );
        assert_eq!(requests.len(), 2);
    }

    #[tokio::test]
    async fn rejects_scopes_the_identity_provider_did_not_receive() {
        let (endpoint, worker) = server(vec![
            (
                "200 OK",
                r#"{"access_token":"jag-test","issued_token_type":"urn:ietf:params:oauth:token-type:id-jag","token_type":"N_A","scope":"read admin"}"#,
            ),
            (
                "200 OK",
                r#"{"access_token":"access-test","token_type":"Bearer","expires_in":300}"#,
            ),
        ]);
        let exchange = EnterpriseExchange::new(endpoint.clone(), endpoint).unwrap();
        assert!(
            exchange
                .exchange(
                    "identity",
                    &creds(),
                    &creds(),
                    "https://as.example/",
                    "https://mcp.example/",
                    "read"
                )
                .await
                .is_err()
        );
        assert_eq!(worker.join().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn rejects_resource_scopes_beyond_the_identity_providers_grant() {
        let (endpoint, worker) = server(vec![
            (
                "200 OK",
                r#"{"access_token":"jag-test","issued_token_type":"urn:ietf:params:oauth:token-type:id-jag","token_type":"N_A","scope":"read"}"#,
            ),
            (
                "200 OK",
                r#"{"access_token":"access-test","token_type":"Bearer","expires_in":300,"scope":"read write"}"#,
            ),
        ]);
        let exchange = EnterpriseExchange::new(endpoint.clone(), endpoint).unwrap();
        assert!(
            exchange
                .exchange(
                    "identity",
                    &creds(),
                    &creds(),
                    "https://as.example/",
                    "https://mcp.example/",
                    "read write"
                )
                .await
                .is_err()
        );
        let requests = worker.join().unwrap();
        assert_eq!(requests.len(), 2);
        let body = requests[1].split_once("\r\n\r\n").unwrap().1;
        let form: std::collections::HashMap<_, _> = url::form_urlencoded::parse(body.as_bytes())
            .into_owned()
            .collect();
        assert_eq!(form.get("scope").map(String::as_str), Some("read"));
    }

    #[test]
    fn inbound_verification_requires_pinned_issuer_resource_identity_and_scope() {
        use jsonwebtoken::{EncodingKey, Header, encode};
        use serde_json::json;
        let key = b"a long test-only shared secret for JWT signing";
        let verifier = InboundVerifier::new(
            DecodingKey::from_secret(key),
            Algorithm::HS256,
            "https://as.example/".into(),
            "https://idp.example/".into(),
            "https://mcp.example/".into(),
        )
        .unwrap();
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs();
        let sign = |issuer: &str, audience: &str, identity_issuer: &str, scope: &str, exp: u64| {
            encode(&Header::new(Algorithm::HS256), &json!({
                "iss": issuer, "aud": audience, "sub": "person-1", "assertion_iss": identity_issuer,
                "scope": scope, "exp": exp,
            }), &EncodingKey::from_secret(key)).unwrap()
        };
        let good = sign(
            "https://as.example/",
            "https://mcp.example/",
            "https://idp.example/",
            "read write",
            now + 300,
        );
        assert_eq!(
            verifier.verify(&good, "read").unwrap(),
            InboundIdentity {
                identity_issuer: "https://idp.example/".into(),
                subject: "person-1".into()
            }
        );
        for (issuer, audience, idp, scope, expiry) in [
            (
                "https://other-as.example/",
                "https://mcp.example/",
                "https://idp.example/",
                "read",
                now + 300,
            ),
            (
                "https://as.example/",
                "https://other-mcp.example/",
                "https://idp.example/",
                "read",
                now + 300,
            ),
            (
                "https://as.example/",
                "https://mcp.example/",
                "https://other-idp.example/",
                "read",
                now + 300,
            ),
            (
                "https://as.example/",
                "https://mcp.example/",
                "https://idp.example/",
                "write",
                now + 300,
            ),
            (
                "https://as.example/",
                "https://mcp.example/",
                "https://idp.example/",
                "read",
                now.saturating_sub(120),
            ),
        ] {
            assert!(
                verifier
                    .verify(&sign(issuer, audience, idp, scope, expiry), "read")
                    .is_err(),
                "accepted invalid trust or scope"
            );
        }
    }

    #[test]
    fn authplane_identity_requires_pinned_provenance_and_federated_subject() {
        use jsonwebtoken::{EncodingKey, Header, encode};
        use serde_json::json;
        let key = b"a long test-only shared secret for JWT signing";
        let verifier = InboundVerifier::new_authplane(
            DecodingKey::from_secret(key),
            Algorithm::HS256,
            "https://as.example/".into(),
            "https://idp.example/".into(),
            "https://mcp.example/".into(),
        )
        .unwrap();
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs();
        let sign = |subject: &str, actor: &str| {
            encode(
                &Header::new(Algorithm::HS256),
                &json!({
                    "iss": "https://as.example/", "aud": "https://mcp.example/",
                    "sub": subject, "act": {"sub": actor}, "scope": "read", "exp": now + 300,
                }),
                &EncodingKey::from_secret(key),
            )
            .unwrap()
        };
        let good = sign("https://idp.example/:alice", "https://idp.example/");
        assert_eq!(
            verifier.verify(&good, "read").unwrap(),
            InboundIdentity {
                identity_issuer: "https://idp.example/".into(),
                subject: "alice".into(),
            }
        );
        for (subject, actor) in [
            ("https://idp.example/:alice", "https://other-idp.example/"),
            ("alice", "https://idp.example/"),
            ("https://idp.example/:", "https://idp.example/"),
        ] {
            assert!(verifier.verify(&sign(subject, actor), "read").is_err());
        }
        let conflicting = encode(
            &Header::new(Algorithm::HS256),
            &json!({
                "iss": "https://as.example/", "aud": "https://mcp.example/",
                "sub": "https://idp.example/:alice", "act": {"sub": "https://idp.example/"},
                "assertion_iss": "https://other-idp.example/", "scope": "read", "exp": now + 300,
            }),
            &EncodingKey::from_secret(key),
        )
        .unwrap();
        assert!(verifier.verify(&conflicting, "read").is_err());
        let legacy = InboundVerifier::new(
            DecodingKey::from_secret(key),
            Algorithm::HS256,
            "https://as.example/".into(),
            "https://idp.example/".into(),
            "https://mcp.example/".into(),
        )
        .unwrap();
        assert!(legacy.verify(&good, "read").is_err());

        if let Ok(token) = std::env::var("HEARTH_TEST_AUTHPLANE_TOKEN") {
            let jwks: jsonwebtoken::jwk::JwkSet = serde_json::from_str(
                &std::env::var("HEARTH_TEST_AUTHPLANE_JWKS").expect("live test JWKS"),
            )
            .unwrap();
            let header = jsonwebtoken::decode_header(&token).unwrap();
            assert_eq!(header.alg, Algorithm::ES256);
            let jwk = jwks
                .find(header.kid.as_deref().expect("live token key id"))
                .unwrap();
            let live = InboundVerifier::new_authplane(
                DecodingKey::from_jwk(jwk).unwrap(),
                Algorithm::ES256,
                "http://127.0.0.1:19000".into(),
                "https://8.8.8.8:18443".into(),
                "https://resource.example.test/mcp".into(),
            )
            .unwrap();
            assert_eq!(
                live.verify(&token, "tools/echo").unwrap(),
                InboundIdentity {
                    identity_issuer: "https://8.8.8.8:18443".into(),
                    subject: "alice".into(),
                }
            );
            assert!(live.verify(&token, "tools/write").is_err());
            println!("AUTHPLANE_LIVE_VERIFIER_OK");
        }
    }

    #[test]
    fn inbound_rejects_recently_expired_tokens() {
        let (verifier, key, now) = inbound_time_fixture();
        let token = inbound_time_token(&key, now.saturating_sub(30), None);
        assert!(verifier.verify(&token, "read").is_err());
    }

    #[test]
    fn inbound_rejects_not_yet_valid_tokens() {
        let (verifier, key, now) = inbound_time_fixture();
        let token = inbound_time_token(&key, now + 300, Some(now + 120));
        assert!(verifier.verify(&token, "read").is_err());
    }

    fn inbound_time_fixture() -> (InboundVerifier, Vec<u8>, u64) {
        let key = b"a long test-only shared secret for JWT signing".to_vec();
        let verifier = InboundVerifier::new(
            DecodingKey::from_secret(&key),
            Algorithm::HS256,
            "https://as.example/".into(),
            "https://idp.example/".into(),
            "https://mcp.example/".into(),
        )
        .unwrap();
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs();
        (verifier, key, now)
    }

    fn inbound_time_token(key: &[u8], exp: u64, nbf: Option<u64>) -> String {
        let mut claims = serde_json::json!({
            "iss": "https://as.example/", "aud": "https://mcp.example/",
            "sub": "person-1", "assertion_iss": "https://idp.example/",
            "scope": "read", "exp": exp,
        });
        if let Some(nbf) = nbf {
            claims["nbf"] = nbf.into();
        }
        jsonwebtoken::encode(
            &jsonwebtoken::Header::new(Algorithm::HS256),
            &claims,
            &jsonwebtoken::EncodingKey::from_secret(key),
        )
        .unwrap()
    }

    #[tokio::test]
    async fn exchanges_the_assertion_for_a_resource_specific_token() {
        let (endpoint, worker) = server(vec![
            (
                "200 OK",
                r#"{"access_token":"jag-test","issued_token_type":"urn:ietf:params:oauth:token-type:id-jag","token_type":"N_A"}"#,
            ),
            (
                "200 OK",
                r#"{"access_token":"access-test","token_type":"Bearer","expires_in":300,"scope":"read"}"#,
            ),
        ]);
        let exchange = EnterpriseExchange::new(endpoint.clone(), endpoint).unwrap();
        let result = exchange
            .exchange(
                "identity-test",
                &creds(),
                &creds(),
                "https://as.example/",
                "https://mcp.example/",
                "read",
            )
            .await
            .unwrap();
        assert_eq!(result.token(), "access-test");
        assert_eq!(result.expires_in(), Duration::from_secs(300));
        assert_eq!(result.scope(), Some("read"));
        let requests = worker.join().unwrap();
        let first = requests[0].split_once("\r\n\r\n").unwrap().1;
        let second = requests[1].split_once("\r\n\r\n").unwrap().1;
        let first: std::collections::HashMap<_, _> = url::form_urlencoded::parse(first.as_bytes())
            .into_owned()
            .collect();
        let second: std::collections::HashMap<_, _> =
            url::form_urlencoded::parse(second.as_bytes())
                .into_owned()
                .collect();
        assert_eq!(
            first.get("subject_token").map(String::as_str),
            Some("identity-test")
        );
        assert_eq!(
            first.get("audience").map(String::as_str),
            Some("https://as.example/")
        );
        assert_eq!(
            first.get("resource").map(String::as_str),
            Some("https://mcp.example/")
        );
        assert_eq!(
            second.get("assertion").map(String::as_str),
            Some("jag-test")
        );
        assert_eq!(second.get("resource"), first.get("resource"));
        assert_eq!(second.get("scope").map(String::as_str), Some("read"));
    }

    #[tokio::test]
    async fn rejects_an_idp_refusal_without_exposing_its_body() {
        let (endpoint, worker) = server(vec![("403 Forbidden", r#"{"error":"identity-secret"}"#)]);
        let exchange = EnterpriseExchange::new(endpoint.clone(), endpoint).unwrap();
        let error = match exchange
            .exchange(
                "identity-secret",
                &creds(),
                &creds(),
                "https://as.example/",
                "https://mcp.example/",
                "read",
            )
            .await
        {
            Ok(_) => panic!("refusal returned an access token"),
            Err(error) => error,
        };
        assert!(!error.to_string().contains("identity-secret"));
        assert_eq!(worker.join().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn rejects_the_wrong_grant_type_before_redeeming_it() {
        let (endpoint, worker) = server(vec![
            (
                "200 OK",
                r#"{"access_token":"not-a-jag","issued_token_type":"wrong","token_type":"N_A"}"#,
            ),
            (
                "200 OK",
                r#"{"access_token":"access-test","token_type":"Bearer","expires_in":300}"#,
            ),
        ]);
        let exchange = EnterpriseExchange::new(endpoint.clone(), endpoint).unwrap();
        assert!(
            exchange
                .exchange(
                    "identity",
                    &creds(),
                    &creds(),
                    "https://as.example/",
                    "https://mcp.example/",
                    "read"
                )
                .await
                .is_err()
        );
        assert_eq!(worker.join().unwrap().len(), 1);
    }

    #[test]
    fn refuses_cleartext_and_credential_bearing_endpoints() {
        for input in [
            "http://remote.example/token",
            "https://user:secret@remote.example/token",
        ] {
            assert!(
                check_endpoint(&Url::parse(input).unwrap()).is_err(),
                "accepted {input}"
            );
        }
    }
}

//! PACT's A2A 1.0 and OAuth device authorization wire contracts.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::PactError;

/// Provider-published card; informational A2A fields are preserved verbatim.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentCard {
    /// Provider-published display name.
    pub name: String,
    /// Protocol bindings advertised by the provider, in card order.
    pub supported_interfaces: Vec<AgentInterface>,
    /// Security schemes keyed by their names in the card.
    pub security_schemes: BTreeMap<String, SecurityScheme>,
    /// Alternative combinations of schemes accepted by the provider.
    pub security_requirements: Vec<SecurityRequirement>,
    /// Other card fields retained when forwarding or serializing the card.
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

impl AgentCard {
    /// Return the URL of the first advertised HTTP+JSON 1.0 interface.
    ///
    /// Rejects a missing match or an empty URL on the first match. This selects
    /// a string from the card; it does not validate the URL or establish trust
    /// in the advertised endpoint.
    pub fn interface_url(&self) -> Result<&str, PactError> {
        self.supported_interfaces
            .iter()
            .find(|interface| {
                interface.protocol_binding == "HTTP+JSON" && interface.protocol_version == "1.0"
            })
            .map(|interface| interface.url.as_str())
            .filter(|url| !url.is_empty())
            .ok_or_else(|| PactError("card has no HTTP+JSON 1.0 interface".into()))
    }

    /// Require a standalone personal-agent Bearer JWT security alternative.
    ///
    /// This checks the advertised scheme and empty scope list, not a token or
    /// the provider's identity.
    pub fn validate_identity(&self) -> Result<(), PactError> {
        if self.security_requirements.iter().any(|requirement| {
            requirement.schemes.len() == 1
                && requirement
                    .schemes
                    .iter()
                    .any(|(name, scopes)| scopes.list.is_empty() && self.is_identity_scheme(name))
        }) {
            Ok(())
        } else {
            Err(PactError(
                "card must allow a personal-agent JWT alone".into(),
            ))
        }
    }

    fn is_identity_scheme(&self, name: &str) -> bool {
        self.security_schemes
            .get(name)
            .and_then(|scheme| scheme.http_auth_security_scheme.as_ref())
            .is_some_and(|scheme| {
                scheme.scheme.eq_ignore_ascii_case("Bearer")
                    && scheme.bearer_format.as_deref() == Some("JWT")
            })
    }

    /// Select the first device-code delegation flow advertised alongside PA identity.
    ///
    /// The card must also allow PA identity alone and provide a nonempty OAuth
    /// metadata URL. This does not validate or contact the advertised endpoints.
    pub fn device_flow(&self) -> Result<&DeviceCodeFlow, PactError> {
        self.validate_identity()?;
        for requirement in &self.security_requirements {
            if requirement.schemes.len() != 2
                || !requirement
                    .schemes
                    .iter()
                    .any(|(name, scopes)| scopes.list.is_empty() && self.is_identity_scheme(name))
            {
                continue;
            }
            for name in requirement.schemes.keys() {
                if let Some(flow) = self
                    .security_schemes
                    .get(name)
                    .and_then(|scheme| scheme.oauth2_security_scheme.as_ref())
                    .filter(|scheme| {
                        scheme
                            .oauth2_metadata_url
                            .as_deref()
                            .is_some_and(|url| !url.trim().is_empty())
                    })
                    .and_then(|scheme| scheme.flows.device_code.as_ref())
                {
                    return Ok(flow);
                }
            }
        }
        Err(PactError("card does not advertise PACT delegation".into()))
    }
}

/// One A2A protocol binding advertised on an Agent Card.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentInterface {
    /// Advertised endpoint; parsing this field does not validate the URL.
    pub url: String,
    /// Advertised protocol binding, such as `HTTP+JSON`.
    pub protocol_binding: String,
    /// Advertised protocol version, such as `1.0`.
    pub protocol_version: String,
}

/// A2A security scheme wrapper; unrelated A2A schemes remain round-trippable.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SecurityScheme {
    /// HTTP authentication scheme, when present.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub http_auth_security_scheme: Option<HttpAuthSecurityScheme>,
    /// OAuth 2.0 scheme, when present.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub oauth2_security_scheme: Option<OAuth2SecurityScheme>,
    /// Other scheme fields retained for round trips.
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// Bearer identity scheme from PACT §2.1.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HttpAuthSecurityScheme {
    /// HTTP authentication scheme name.
    pub scheme: String,
    /// Advertised bearer token format, when present.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bearer_format: Option<String>,
}

/// OAuth metadata and flows advertised by a delegation-capable Brand.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OAuth2SecurityScheme {
    /// OAuth flows advertised for this scheme.
    pub flows: OAuthFlows,
    /// Advertised OAuth metadata URL, when present; not validated on parsing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub oauth2_metadata_url: Option<String>,
    /// Other scheme fields retained for round trips.
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// Supported OAuth flows, preserving extensions and other standard flows.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OAuthFlows {
    /// Device authorization flow, when advertised.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device_code: Option<DeviceCodeFlow>,
    /// Other flows or extensions retained for round trips.
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// RFC 8628 endpoints and Brand-defined scope descriptions, PACT §5.1.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceCodeFlow {
    /// Advertised device authorization endpoint.
    pub device_authorization_url: String,
    /// Advertised token endpoint.
    pub token_url: String,
    /// Scope identifiers mapped to provider descriptions.
    pub scopes: BTreeMap<String, String>,
}

impl DeviceCodeFlow {
    /// Require at least one syntactically valid scope advertised by this flow.
    ///
    /// Every requested scope must be nonempty, use allowed ASCII scope bytes,
    /// and appear in the advertised scope map. This does not authorize a request.
    pub fn validate_scopes(&self, scopes: &[String]) -> Result<(), PactError> {
        if scopes.is_empty()
            || scopes.iter().any(|scope| {
                scope.is_empty()
                    || !scope.bytes().all(|byte| {
                        byte == 0x21
                            || (0x23..=0x5b).contains(&byte)
                            || (0x5d..=0x7e).contains(&byte)
                    })
                    || !self.scopes.contains_key(scope)
            })
        {
            return Err(PactError(
                "request only scope ids advertised on the card".into(),
            ));
        }
        Ok(())
    }
}

/// One alternative combination of A2A authentication schemes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SecurityRequirement {
    /// Scheme names mapped to their required scope lists; entries are combined.
    pub schemes: BTreeMap<String, ScopeList>,
}

/// A2A wraps each requirement's scope list in an object.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScopeList {
    /// Scope identifiers required by the associated scheme.
    pub list: Vec<String>,
}

/// A2A message; extension parts and receipt metadata survive forwarding.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Message {
    /// Sender-provided message identifier.
    pub message_id: String,
    /// Wire role, such as `ROLE_USER`.
    pub role: String,
    /// Ordered wire parts, retained as JSON values.
    pub parts: Vec<Value>,
    /// Optional conversation context identifier.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_id: Option<String>,
    /// Optional task identifier.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_id: Option<String>,
    /// Optional message metadata.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metadata: Option<Value>,
    /// Other message fields retained for forwarding.
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

impl Message {
    /// Validate PACT §4.1's supported incoming user text message shape.
    ///
    /// Requires a nonblank message ID, `ROLE_USER`, no task ID, and at least
    /// one nonblank text part, with a text string in every part. Rejects empty
    /// context IDs and data, file, raw, or URL part fields; other metadata and
    /// extension fields are retained.
    pub fn validate_user_text(&self) -> Result<(), PactError> {
        if self.message_id.trim().is_empty()
            || self.role != "ROLE_USER"
            || self.task_id.is_some()
            || self.context_id.as_ref().is_some_and(|id| id.is_empty())
            || self.parts.is_empty()
            || self.parts.iter().any(|part| {
                !part.get("text").is_some_and(Value::is_string)
                    || part.get("data").is_some()
                    || part.get("file").is_some()
                    || part.get("raw").is_some()
                    || part.get("url").is_some()
            })
            || !self.parts.iter().any(|part| {
                part.get("text")
                    .and_then(Value::as_str)
                    .is_some_and(|text| !text.trim().is_empty())
            })
        {
            return Err(PactError(
                "expected a user text message without taskId".into(),
            ));
        }
        Ok(())
    }
}

/// HTTP+JSON request for the `message:send` operation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SendMessageRequest {
    /// Message to send.
    pub message: Message,
    /// Optional operation configuration.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub configuration: Option<Value>,
    /// Optional request metadata.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metadata: Option<Value>,
}

/// Form body for a device authorization request; client id is the PA issuer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceAuthorizationRequest {
    /// Client identifier; the personal-agent issuer in PACT.
    pub client_id: String,
    /// Space-delimited requested scope identifiers.
    pub scope: String,
}

/// Device grant response, containing a confidential polling credential.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceAuthorizationResponse {
    /// Confidential credential used to poll for authorization.
    pub device_code: String,
    /// Code the user enters at the verification URI.
    pub user_code: String,
    /// URI the user visits to authorize the request.
    pub verification_uri: String,
    /// Optional verification URI containing the user code.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verification_uri_complete: Option<String>,
    /// Device-code lifetime in seconds.
    pub expires_in: u64,
    /// Minimum polling interval in seconds; defaults to five when omitted.
    #[serde(default = "default_poll_interval")]
    pub interval: u64,
}

const fn default_poll_interval() -> u64 {
    5
}

/// RFC 8628's registered grant type.
pub const DEVICE_CODE_GRANT_TYPE: &str = "urn:ietf:params:oauth:grant-type:device_code";

/// Form body for a device grant poll; never log the device credential.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceTokenRequest {
    /// OAuth grant type, normally [`DEVICE_CODE_GRANT_TYPE`].
    pub grant_type: String,
    /// Confidential device credential returned by authorization.
    pub device_code: String,
    /// Client identifier used for the authorization request.
    pub client_id: String,
}

/// Successful OAuth token response; credentials deliberately have no Debug impl.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TokenResponse {
    /// Type of the issued access token.
    pub token_type: String,
    /// Confidential access token.
    pub access_token: String,
    /// Optional confidential refresh token.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refresh_token: Option<String>,
    /// Access-token lifetime in seconds.
    pub expires_in: u64,
    /// Granted scope string.
    pub scope: String,
}

/// OAuth error code, retained independently of the transport status.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OAuthError {
    /// OAuth error code.
    pub error: String,
    /// Optional provider-supplied description.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_description: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn card() -> Value {
        json!({
            "name": "Example Brand",
            "supportedInterfaces": [
                {"url":"https://provider.test/grpc","protocolBinding":"GRPC","protocolVersion":"1.0"},
                {"url":"https://provider.test/a2a/brand","protocolBinding":"HTTP+JSON","protocolVersion":"1.0"}
            ],
            "securitySchemes": {
                "identity": {"httpAuthSecurityScheme":{"scheme":"Bearer","bearerFormat":"JWT"}},
                "delegation": {"oauth2SecurityScheme":{
                    "flows":{"deviceCode":{
                        "deviceAuthorizationUrl":"https://provider.test/oauth/device",
                        "tokenUrl":"https://provider.test/oauth/token",
                        "scopes":{"orders:read":"Read orders","orders:cancel":"Cancel orders"}
                    }},
                    "oauth2MetadataUrl":"https://provider.test/oauth/.well-known/oauth-authorization-server"
                }}
            },
            "securityRequirements":[
                {"schemes":{"identity":{"list":[]}}},
                {"schemes":{"identity":{"list":[]},"delegation":{"list":[]}}}
            ],
            "provider":{"organization":"Example","url":"https://provider.test"},
            "version":"0.1.0",
            "capabilities":{"streaming":false},
            "skills":[{"id":"orders","name":"Orders","description":"Order support","tags":["orders"]}]
        })
    }

    #[test]
    fn card_round_trip_preserves_informational_fields_and_selects_interface_by_binding() {
        let raw = card();
        let card: AgentCard = serde_json::from_value(raw.clone()).unwrap();
        assert_eq!(
            card.interface_url().unwrap(),
            "https://provider.test/a2a/brand"
        );
        assert!(card.validate_identity().is_ok());
        assert_eq!(serde_json::to_value(&card).unwrap(), raw);
    }

    #[test]
    fn delegation_requires_both_declared_schemes_and_standalone_identity() {
        let card: AgentCard = serde_json::from_value(card()).unwrap();
        let flow = card.device_flow().unwrap();
        assert_eq!(flow.token_url, "https://provider.test/oauth/token");
        assert!(flow.validate_scopes(&["orders:read".into()]).is_ok());
        assert!(flow.validate_scopes(&["admin".into()]).is_err());
        assert!(
            flow.validate_scopes(&["orders:read orders:cancel".into()])
                .is_err()
        );
        assert!(flow.validate_scopes(&[]).is_err());
        let mut raw = serde_json::to_value(card).unwrap();
        raw["securityRequirements"] = json!([{"schemes":{"delegation":{"list":[]}}}]);
        let card: AgentCard = serde_json::from_value(raw).unwrap();
        assert!(card.device_flow().is_err());
    }

    #[test]
    fn message_round_trip_preserves_context_configuration_and_receipt_metadata() {
        let raw = json!({"message":{
            "messageId":"m-001","role":"ROLE_USER","contextId":"ctx-1",
            "parts":[{"text":"Cancel my order","metadata":{"language":"en"}}],
            "metadata":{"example.extension":true}
        },"configuration":{"blocking":true},"metadata":{"trace":"opaque"}});
        let request: SendMessageRequest = serde_json::from_value(raw.clone()).unwrap();
        assert!(request.message.validate_user_text().is_ok());
        assert_eq!(serde_json::to_value(request).unwrap(), raw);
        let reply = json!({"messageId":"r-1","role":"ROLE_AGENT","parts":[{"text":"Done"}],
            "contextId":"ctx-1","metadata":{"pact.receipt":{"jws":"signed","claims":{"grantId":"g-1"}}}});
        let message: Message = serde_json::from_value(reply.clone()).unwrap();
        assert_eq!(serde_json::to_value(message).unwrap(), reply);
    }

    #[test]
    fn user_message_rejects_blank_text_other_part_kinds_and_task_ids() {
        let valid = json!({"messageId":"m-1","role":"ROLE_USER","parts":[{"text":"Hello"}]});
        for (field, value) in [
            ("parts", json!([{"text":"  "}])),
            (
                "parts",
                json!([{"file":{"uri":"https://provider.test/file"}}]),
            ),
            ("role", json!("ROLE_AGENT")),
            ("taskId", json!("task-1")),
            ("messageId", json!("")),
        ] {
            let mut raw = valid.clone();
            raw[field] = value;
            let message: Message = serde_json::from_value(raw).unwrap();
            assert!(
                message.validate_user_text().is_err(),
                "invalid {field} must be rejected"
            );
        }
    }

    #[test]
    fn device_code_and_token_shapes_round_trip_without_renaming_oauth_fields() {
        let raw = json!({"device_code":"device-secret","user_code":"WDJB-MJHT",
            "verification_uri":"https://brand.test/login","verification_uri_complete":"https://brand.test/login?user_code=WDJB-MJHT",
            "expires_in":600,"interval":5});
        let response: DeviceAuthorizationResponse = serde_json::from_value(raw.clone()).unwrap();
        assert_eq!(serde_json::to_value(response).unwrap(), raw);
        let raw = json!({"device_code":"device-secret","user_code":"WDJB-MJHT",
            "verification_uri":"https://brand.test/login","expires_in":600});
        let response: DeviceAuthorizationResponse = serde_json::from_value(raw).unwrap();
        assert_eq!(response.interval, 5, "RFC 8628 default polling interval");
        let raw = json!({"token_type":"Bearer","access_token":"access-secret","refresh_token":"refresh-secret",
            "expires_in":3600,"scope":"orders:read"});
        let response: TokenResponse = serde_json::from_value(raw.clone()).unwrap();
        assert!(
            response.scope == "orders:read",
            "approved scope is preserved even when reduced"
        );
        assert_eq!(serde_json::to_value(response).unwrap(), raw);
        let request = DeviceTokenRequest {
            grant_type: DEVICE_CODE_GRANT_TYPE.into(),
            device_code: "device-secret".into(),
            client_id: "https://pa.test".into(),
        };
        let raw = serde_json::to_value(&request).unwrap();
        assert_eq!(raw["grant_type"], DEVICE_CODE_GRANT_TYPE);
        assert!(serde_json::from_value::<DeviceTokenRequest>(raw).unwrap() == request);
    }

    #[test]
    fn oauth_errors_preserve_protocol_reason() {
        for reason in [
            "authorization_pending",
            "slow_down",
            "access_denied",
            "expired_token",
            "invalid_scope",
        ] {
            let raw = json!({"error":reason});
            let error: OAuthError = serde_json::from_value(raw.clone()).unwrap();
            assert_eq!(error.error, reason);
            assert_eq!(serde_json::to_value(error).unwrap(), raw);
        }
    }
    #[test]
    fn identity_accepts_unrelated_oauth_scheme_without_metadata() {
        let mut raw = card();
        raw["securitySchemes"]["delegation"] = json!({"oauth2SecurityScheme":{
            "flows":{"authorizationCode":{
                "authorizationUrl":"https://provider.test/authorize",
                "tokenUrl":"https://provider.test/token",
                "scopes":{"orders:read":"Read orders"}
            }}
        }});
        let card: AgentCard = serde_json::from_value(raw.clone())
            .expect("unrelated A2A OAuth schemes do not require RFC 8414 metadata");
        assert!(card.validate_identity().is_ok());
        assert!(card.device_flow().is_err());
        assert_eq!(serde_json::to_value(card).unwrap(), raw);
    }

    #[test]
    fn delegation_accepts_declared_oauth_requirement_scopes() {
        let mut raw = card();
        raw["securityRequirements"][1]["schemes"]["delegation"]["list"] = json!(["orders:read"]);
        let card: AgentCard = serde_json::from_value(raw).unwrap();
        assert!(
            card.device_flow().is_ok(),
            "OAuth requirement scope lists may be nonempty"
        );
    }

    #[test]
    fn delegated_flow_requires_nonempty_metadata_even_when_identity_is_available() {
        for value in [Value::Null, json!(""), json!("  ")] {
            let mut raw = card();
            let scheme = raw["securitySchemes"]["delegation"]["oauth2SecurityScheme"]
                .as_object_mut()
                .unwrap();
            if value.is_null() {
                scheme.remove("oauth2MetadataUrl");
            } else {
                scheme.insert("oauth2MetadataUrl".into(), value);
            }
            let card: AgentCard = serde_json::from_value(raw).unwrap();
            assert!(card.validate_identity().is_ok());
            assert!(
                card.device_flow().is_err(),
                "PACT device delegation needs metadata"
            );
        }
    }
}

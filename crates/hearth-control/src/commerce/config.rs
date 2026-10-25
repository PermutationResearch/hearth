//! Operator-owned payment endpoints and the fixed protocol helper.

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use super::AtomicAmount;
use super::driver::Runtime;
use crate::{Error, Result};

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PaymentsConfig {
    pub program: PathBuf,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub services: Vec<PaymentService>,
    /// Local fixtures only. Production endpoints require HTTPS.
    #[serde(default)]
    pub allow_loopback: bool,
    #[serde(skip)]
    pub(crate) runtime: Arc<Runtime>,
}

impl PaymentsConfig {
    pub fn new(program: PathBuf, args: Vec<String>, services: Vec<PaymentService>) -> Self {
        Self {
            program,
            args,
            services,
            allow_loopback: false,
            runtime: Arc::default(),
        }
    }

    pub fn validate(&self) -> Result<()> {
        if !self.program.is_absolute() {
            return Err(Error::Invalid(
                "payment helper program must be absolute".into(),
            ));
        }
        let mut ids = BTreeSet::new();
        for service in &self.services {
            service.validate(self.allow_loopback)?;
            if !ids.insert(&service.id) {
                return Err(Error::Invalid("payment service IDs must be unique".into()));
            }
        }
        Ok(())
    }

    pub async fn shutdown(&self) -> Result<()> {
        self.runtime.shutdown().await
    }

    pub(crate) fn service(&self, id: &str) -> Result<&PaymentService> {
        self.validate()?;
        self.services
            .iter()
            .find(|s| s.id == id)
            .ok_or_else(|| Error::NotFound("no configured payment service".into()))
    }
}

fn method() -> String {
    "POST".into()
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct PaymentService {
    pub id: String,
    pub name: String,
    pub mode: String,
    pub protocol: String,
    pub network: String,
    pub asset: String,
    pub recipient: String,
    pub max_amount: AtomicAmount,
    pub url: String,
    /// Payment resource identity only; requests still use `url`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resource_url: Option<String>,
    pub transport: String,
    #[serde(default = "method")]
    pub method: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub headers_env: Option<String>,
    /// HTTP challenge/retry binding. Only `X-Request-ID` is supported.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_id_header: Option<String>,
    pub rpc_url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wholesale_amount: Option<AtomicAmount>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub markup_basis_points: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub facilitator_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub challenge_secret_env: Option<String>,
}

impl PaymentService {
    pub fn chain_id(&self) -> Result<i64> {
        self.network
            .strip_prefix("eip155:")
            .and_then(|s| s.parse::<i64>().ok())
            .filter(|n| (1..=9_007_199_254_740_991).contains(n))
            .ok_or_else(|| Error::Invalid("payment service requires an EVM chain ID".into()))
    }

    fn validate(&self, loopback: bool) -> Result<()> {
        let id = &self.id;
        if id.is_empty()
            || id.len() > 64
            || !id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
            || self.name.trim().is_empty()
            || self.name.len() > 200
            || !matches!(self.mode.as_str(), "direct" | "retail")
            || !matches!(self.protocol.as_str(), "x402" | "mpp")
            || !matches!(self.transport.as_str(), "http" | "mcp")
            || !matches!(self.method.as_str(), "GET" | "POST")
            || self.max_amount.units() <= 0
            || !address(&self.asset)
            || !address(&self.recipient)
            || (self.transport == "mcp" && self.tool_name.as_ref().is_none_or(|n| n.is_empty()))
        {
            return Err(Error::Invalid(
                "invalid payment service configuration".into(),
            ));
        }
        self.chain_id()?;
        endpoint(&self.url, loopback)?;
        endpoint(&self.rpc_url, loopback)?;
        if self.request_id_header.as_ref().is_some_and(|header| {
            self.transport != "http" || !header.eq_ignore_ascii_case("X-Request-ID")
        }) {
            return Err(Error::Invalid(
                "unsupported vendor request ID header".into(),
            ));
        }
        if let Some(resource) = &self.resource_url
            && (resource.is_empty()
                || resource.len() > 2048
                || resource
                    .bytes()
                    .any(|b| b.is_ascii_whitespace() || b.is_ascii_control())
                || url::Url::parse(resource).is_err())
        {
            return Err(Error::Invalid("invalid payment resource URI".into()));
        }
        if let Some(url) = &self.facilitator_url {
            endpoint(url, loopback)?;
        }
        for env in [&self.headers_env, &self.challenge_secret_env]
            .into_iter()
            .flatten()
        {
            if env.is_empty()
                || !env
                    .bytes()
                    .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
            {
                return Err(Error::Invalid(
                    "payment credential references must be environment variable names".into(),
                ));
            }
        }
        if self.mode == "retail" {
            let wholesale = self
                .wholesale_amount
                .ok_or_else(|| Error::Invalid("retail service requires wholesale amount".into()))?;
            let retail = super::retail_price(
                wholesale,
                self.markup_basis_points.unwrap_or(0),
                AtomicAmount::parse("0")?,
            )?;
            if retail.units() <= 0
                || retail > self.max_amount
                || (self.protocol == "x402" && self.facilitator_url.is_none())
                || (self.protocol == "mpp" && self.challenge_secret_env.is_none())
            {
                return Err(Error::Invalid(
                    "invalid retail price or payment verifier configuration".into(),
                ));
            }
        }
        Ok(())
    }
}

pub(crate) fn address(s: &str) -> bool {
    s.len() == 42 && s.starts_with("0x") && s[2..].bytes().all(|b| b.is_ascii_hexdigit())
}

fn endpoint(s: &str, loopback: bool) -> Result<()> {
    let url = url::Url::parse(s).map_err(|_| Error::Invalid("invalid payment endpoint".into()))?;
    let local = url
        .host_str()
        .is_some_and(|h| matches!(h, "127.0.0.1" | "[::1]" | "localhost"));
    if (url.scheme() != "https" && !(loopback && url.scheme() == "http" && local))
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
    {
        return Err(Error::Invalid(
            "payment endpoints require HTTPS (or explicitly enabled loopback fixtures)".into(),
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{PaymentService, PaymentsConfig};
    use serde_json::{Value, json};
    use std::path::PathBuf;

    fn service() -> Value {
        json!({
            "id":"vendor", "name":"Vendor", "mode":"direct", "protocol":"x402",
            "network":"eip155:84532", "asset":"0x1111111111111111111111111111111111111111",
            "recipient":"0x2222222222222222222222222222222222222222",
            "max_amount":"100", "url":"https://vendor.example/data", "transport":"http",
            "method":"POST", "rpc_url":"https://rpc.example"
        })
    }

    #[test]
    fn absent_request_id_configuration_preserves_serialized_service_terms() {
        let before = service();
        let parsed: PaymentService = serde_json::from_value(before.clone()).unwrap();
        assert_eq!(serde_json::to_value(parsed).unwrap(), before);
    }

    #[test]
    fn request_id_configuration_accepts_only_the_fixed_http_header() {
        for header in ["X-Request-ID", "x-request-id", "x-rEqUeSt-Id"] {
            let mut input = service();
            input["request_id_header"] = header.into();
            let parsed: PaymentService = serde_json::from_value(input).unwrap();
            PaymentsConfig::new(PathBuf::from("/usr/bin/node"), vec![], vec![parsed])
                .validate()
                .unwrap();
        }
        for (header, transport) in [
            ("", "http"),
            ("Authorization", "http"),
            ("X-Request-ID\r\nInjected", "http"),
            ("X-Request-ID ", "http"),
            ("X-Request-ID", "mcp"),
        ] {
            let mut input = service();
            input["request_id_header"] = header.into();
            input["transport"] = transport.into();
            input["tool_name"] = "data".into();
            let parsed: PaymentService = serde_json::from_value(input).unwrap();
            let error = PaymentsConfig::new(PathBuf::from("/usr/bin/node"), vec![], vec![parsed])
                .validate()
                .unwrap_err();
            assert!(error.to_string().contains("request ID header"), "{error}");
        }
    }
}

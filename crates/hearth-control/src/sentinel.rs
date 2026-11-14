//! Control-plane Sentinel client. Its API key never enters a thread or guest.
use std::path::Path;
use std::time::Duration;

use reqwest::header::HeaderValue;
use serde_json::{Value, json};

use crate::{Error, Result};

const MAX_REPLY: usize = 1024 * 1024;

#[derive(Clone)]
pub struct Sentinel {
    client: reqwest::Client,
    base: reqwest::Url,
    key: HeaderValue,
    source: String,
}

impl Sentinel {
    /// Identity of the configured endpoint, without credential material.
    pub fn binding(&self) -> String {
        crate::secret::sha256_hex(
            &json!({"url": self.base.as_str(), "source": self.source}).to_string(),
        )
    }

    /// Read a protected API key and construct a bounded control-plane client.
    pub fn from_file(base: &str, path: &Path, timeout: Duration) -> Result<Self> {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let metadata = std::fs::symlink_metadata(path)
                .map_err(|_| Error::Invalid("Sentinel key file cannot be read".into()))?;
            if !metadata.file_type().is_file() || metadata.permissions().mode() & 0o077 != 0 {
                return Err(Error::Invalid(
                    "Sentinel key must be a private regular file".into(),
                ));
            }
        }
        let key = std::fs::read_to_string(path)
            .map_err(|_| Error::Invalid("Sentinel key file cannot be read".into()))?;
        let mut sentinel = Self::new(base, key.trim(), timeout)?;
        sentinel.source = path.to_string_lossy().into_owned();
        Ok(sentinel)
    }

    /// Build a client with an operator-supplied credential.
    pub fn new(base: &str, key: &str, timeout: Duration) -> Result<Self> {
        let base =
            reqwest::Url::parse(base).map_err(|_| Error::Invalid("invalid Sentinel URL".into()))?;
        let loopback = base.host_str().is_some_and(|host| {
            host == "localhost"
                || host
                    .trim_start_matches('[')
                    .trim_end_matches(']')
                    .parse::<std::net::IpAddr>()
                    .is_ok_and(|ip| ip.is_loopback())
        });
        if !(base.scheme() == "https" || (base.scheme() == "http" && loopback))
            || !base.username().is_empty()
            || base.password().is_some()
            || base.query().is_some()
            || base.fragment().is_some()
            || base.host_str().is_none()
            || !(Duration::from_secs(1)..=Duration::from_secs(60)).contains(&timeout)
        {
            return Err(Error::Invalid(
                "Sentinel URL or timeout is not allowed".into(),
            ));
        }
        let mut key = HeaderValue::from_str(key)
            .map_err(|_| Error::Invalid("invalid Sentinel key".into()))?;
        if key.is_empty() {
            return Err(Error::Invalid("Sentinel key is empty".into()));
        }
        key.set_sensitive(true);
        crate::tls::install_provider();
        let client = reqwest::Client::builder()
            .timeout(timeout)
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|_| Error::Invalid("Sentinel client could not be initialized".into()))?;
        Ok(Self {
            client,
            base,
            key,
            source: "in-memory".into(),
        })
    }

    async fn response(&self, request: reqwest::RequestBuilder) -> Result<Value> {
        let mut response = request
            .header("x-api-key", self.key.clone())
            .send()
            .await
            .map_err(|_| Error::Internal("Sentinel request failed".into()))?;
        if !response.status().is_success() {
            return Err(Error::Internal("Sentinel returned an error".into()));
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|_| Error::Internal("Sentinel response failed".into()))?
        {
            if bytes.len().saturating_add(chunk.len()) > MAX_REPLY {
                return Err(Error::Internal("Sentinel response is too large".into()));
            }
            bytes.extend_from_slice(&chunk);
        }
        serde_json::from_slice(&bytes)
            .map_err(|_| Error::Internal("Sentinel response is invalid".into()))
    }

    /// Inspect only explicitly approved context and look up an approved subject.
    pub async fn inspect(&self, context: &str, inspect: bool, subject: &str) -> Value {
        let mut inspection = json!({"status":"not_requested"});
        let mut reputation = json!({"status":"not_requested"});
        if inspect {
            inspection = match self.inspect_text(context).await {
                Ok(value) => value,
                Err(_) => json!({"status":"unavailable"}),
            };
        }
        if !subject.trim().is_empty() {
            reputation = match self.reputation(subject.trim()).await {
                Ok(value) => value,
                Err(_) => json!({"status":"unavailable"}),
            };
        }
        json!({"inspection": inspection, "reputation": reputation})
    }

    async fn inspect_text(&self, context: &str) -> Result<Value> {
        if context.trim().is_empty() {
            return Err(Error::Invalid("no Sentinel context".into()));
        }
        let url = self
            .base
            .join("/inspect")
            .map_err(|_| Error::Invalid("invalid Sentinel URL".into()))?;
        let data = self
            .response(
                self.client
                    .post(url)
                    .json(&json!({"prompt":context,"mode":"observe","shadowMode":true})),
            )
            .await?;
        let suspicious = data["suspicious"]
            .as_bool()
            .ok_or_else(|| Error::Internal("invalid Sentinel inspection".into()))?;
        if data["_meta"]["enforcement"]["mode"] != "observe"
            || data["_meta"]["enforcement"]["shadowMode"] != true
        {
            return Err(Error::Internal(
                "Sentinel did not confirm observe mode".into(),
            ));
        }
        Ok(
            json!({"status":"inspected", "suspicious":suspicious, "degraded":data["_meta"]["degraded"].as_bool().unwrap_or(true), "reason":data["reason"].as_str(), "note":"Inspection is advisory; it does not establish that content is safe."}),
        )
    }

    async fn reputation(&self, subject: &str) -> Result<Value> {
        let mut url = self
            .base
            .join("/api/sentinel/reputation")
            .map_err(|_| Error::Invalid("invalid Sentinel URL".into()))?;
        url.query_pairs_mut().append_pair("query", subject);
        let data = self.response(self.client.get(url)).await?;
        let score = data["combinedScore"]
            .as_f64()
            .filter(|n| (-100.0..=100.0).contains(n))
            .ok_or_else(|| Error::Internal("invalid Sentinel score".into()))?;
        let confidence = data["confidence"]
            .as_f64()
            .filter(|n| (0.0..=1.0).contains(n))
            .ok_or_else(|| Error::Internal("invalid Sentinel confidence".into()))?;
        let evidence = data["evidenceStatus"]
            .as_str()
            .filter(|s| {
                matches!(
                    *s,
                    "cold_start" | "thin_file" | "developing" | "established"
                )
            })
            .ok_or_else(|| Error::Internal("invalid Sentinel evidence".into()))?;
        let version = data["modelVersion"]
            .as_str()
            .filter(|s| s.len() <= 200)
            .ok_or_else(|| Error::Internal("invalid Sentinel version".into()))?;
        let reasons: Vec<&str> = data["reasonCodes"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .take(32)
            .filter(|s| s.len() <= 200)
            .collect();
        Ok(
            json!({"status":"available","subject":subject,"score":score,"confidence":confidence,"evidenceStatus":evidence,"modelVersion":version,"reasonCodes":reasons}),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn rejects_plaintext_remote_urls_and_embedded_credentials() {
        assert!(Sentinel::new("http://example.com", "test-key", Duration::from_secs(10)).is_err());
        assert!(
            Sentinel::new(
                "https://user@example.com",
                "test-key",
                Duration::from_secs(10)
            )
            .is_err()
        );
        assert!(
            Sentinel::new(
                "https://example.com?token=secret",
                "test-key",
                Duration::from_secs(10)
            )
            .is_err()
        );
        assert!(
            Sentinel::new("http://127.0.0.1:8123", "test-key", Duration::from_secs(10)).is_ok()
        );
        assert!(Sentinel::new("http://[::1]:8123", "test-key", Duration::from_secs(10)).is_ok());
    }
}

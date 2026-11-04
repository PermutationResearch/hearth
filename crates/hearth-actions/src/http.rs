//! One retry policy over reqwest. The values follow `actions/scaleset`:
//! transport errors, 429 and 5xx except 501 are retried; everything else is the
//! caller's to read.

use std::collections::hash_map::RandomState;
use std::hash::{BuildHasher, Hasher};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use reqwest::Method;
use reqwest::header::HeaderMap;
use url::Url;

use crate::error::{ApiError, ApiKind, Error, RateLimitClass, Result};
use crate::wire;

/// How long a response's text is kept in an error.
const MESSAGE_LIMIT: usize = 1024;

#[derive(Debug, Clone, Copy)]
pub struct RetryOptions {
    /// Retries after the first attempt.
    pub max_retries: u32,
    pub wait_min: Duration,
    pub wait_max: Duration,
    /// Bounds one attempt of an ordinary request.
    pub attempt_timeout: Duration,
    /// Bounds one poll attempt. GitHub holds an idle poll for about 50 s.
    pub poll_timeout: Duration,
}

impl Default for RetryOptions {
    fn default() -> Self {
        Self {
            max_retries: 4,
            wait_min: Duration::from_secs(1),
            wait_max: Duration::from_secs(30),
            attempt_timeout: Duration::from_secs(300),
            poll_timeout: Duration::from_secs(120),
        }
    }
}

#[derive(Debug, Clone)]
pub(crate) struct Http {
    client: reqwest::Client,
    retry: RetryOptions,
}

/// One request, resendable as many times as the policy allows.
#[derive(Debug)]
pub(crate) struct Call {
    pub method: Method,
    pub url: Url,
    pub headers: Vec<(&'static str, String)>,
    pub body: Vec<u8>,
    /// Statuses retried for this request alone.
    pub retry_statuses: &'static [u16],
    /// A poll: a stalled or cut-off body is retried with a new window.
    pub poll: bool,
}

impl Call {
    pub fn new(method: Method, url: Url) -> Self {
        Self {
            method,
            url,
            headers: Vec::new(),
            body: Vec::new(),
            retry_statuses: &[],
            poll: false,
        }
    }

    pub fn header(mut self, name: &'static str, value: impl Into<String>) -> Self {
        self.headers.push((name, value.into()));
        self
    }

    pub fn body(mut self, body: Vec<u8>) -> Self {
        self.body = body;
        self
    }

    fn redacted_url(&self) -> String {
        redacted(&self.url)
    }
}

#[derive(Debug)]
pub(crate) struct Response {
    pub status: u16,
    headers: HeaderMap,
    pub body: Vec<u8>,
    method: String,
    url: String,
}

impl Response {
    /// Reads the body as `T`, if the status is the expected one.
    pub fn json<T: serde::de::DeserializeOwned>(self, expected: u16) -> Result<T> {
        let response = self.expect(expected)?;
        wire::decode(&response.body).map_err(|message| Error::Decode {
            url: response.url,
            message,
        })
    }

    pub fn expect(self, expected: u16) -> Result<Self> {
        if self.status == expected {
            Ok(self)
        } else {
            Err(Error::Api(Box::new(self.into_error())))
        }
    }

    pub fn decode_error(&self, message: String) -> Error {
        Error::Decode {
            url: self.url.clone(),
            message,
        }
    }

    pub fn into_error(self) -> ApiError {
        let (kind, message) = classify(self.status, &self.headers, &self.body);
        ApiError {
            method: self.method,
            url: self.url,
            status: self.status,
            kind,
            activity_id: header(&self.headers, "activityid"),
            github_request_id: header(&self.headers, "x-github-request-id"),
            message,
        }
    }
}

impl Http {
    pub fn new(retry: RetryOptions) -> Result<Self> {
        // reqwest is built without a default crypto provider; use rustls' ring
        // provider, as hearth-control does. Err means one is already installed.
        let _ = rustls::crypto::ring::default_provider().install_default();
        let client = reqwest::Client::builder()
            .build()
            .map_err(|e| Error::Invalid(format!("http client: {e}")))?;
        Ok(Self { client, retry })
    }

    pub async fn send(&self, call: &Call) -> Result<Response> {
        let timeout = if call.poll {
            self.retry.poll_timeout
        } else {
            self.retry.attempt_timeout
        };
        let mut attempt = 0;
        loop {
            let wait = match self.attempt(call, timeout).await {
                Attempt::Response(response) => {
                    let retryable = (response.status >= 500 && response.status != 501)
                        || response.status == 429
                        || call.retry_statuses.contains(&response.status);
                    if !retryable || attempt >= self.retry.max_retries {
                        return Ok(response);
                    }
                    self.wait(attempt, Some(&response))
                }
                Attempt::Failed { error, retryable } => {
                    if !retryable || attempt >= self.retry.max_retries {
                        return Err(error);
                    }
                    self.wait(attempt, None)
                }
            };
            tokio::time::sleep(wait).await;
            attempt += 1;
        }
    }

    async fn attempt(&self, call: &Call, timeout: Duration) -> Attempt {
        let failed = |message: String, retryable: bool| Attempt::Failed {
            error: Error::Transport {
                method: call.method.to_string(),
                url: call.redacted_url(),
                message,
            },
            retryable,
        };
        let mut request = self
            .client
            .request(call.method.clone(), call.url.clone())
            .timeout(timeout)
            .body(call.body.clone());
        for (name, value) in &call.headers {
            request = request.header(*name, value);
        }
        let response = match request.send().await {
            Ok(response) => response,
            Err(e) => return failed(e.without_url().to_string(), true),
        };
        let status = response.status().as_u16();
        let headers = response.headers().clone();
        let body = match response.bytes().await {
            Ok(body) => body,
            Err(e) => return failed(e.without_url().to_string(), call.poll),
        };
        Attempt::Response(Response {
            status,
            headers,
            body: wire::trim_bom(&body).to_vec(),
            method: call.method.to_string(),
            url: call.redacted_url(),
        })
    }

    /// A server's `Retry-After` on 429 or 503, in full. Otherwise exponential from
    /// `wait_min`, plus up to half again as jitter, capped at `wait_max`.
    fn wait(&self, attempt: u32, response: Option<&Response>) -> Duration {
        if let Some(r) = response
            && matches!(r.status, 429 | 503)
            && let Some(wait) = retry_after(&r.headers)
        {
            return wait;
        }
        let base = self
            .retry
            .wait_min
            .saturating_mul(2u32.saturating_pow(attempt));
        if base >= self.retry.wait_max {
            return self.retry.wait_max;
        }
        let half = u64::try_from(base.as_millis() / 2).unwrap_or(u64::MAX);
        let jitter = RandomState::new().build_hasher().finish() % (half + 1);
        (base + Duration::from_millis(jitter)).min(self.retry.wait_max)
    }
}

enum Attempt {
    Response(Response),
    Failed { error: Error, retryable: bool },
}

pub(crate) fn redacted(url: &Url) -> String {
    let mut copy = url.clone();
    let _ = copy.set_username("");
    let _ = copy.set_password(None);
    copy.set_query(None);
    copy.set_fragment(None);
    copy.to_string()
}

fn header(headers: &HeaderMap, name: &str) -> Option<String> {
    headers
        .get(name)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string)
}

fn retry_after(headers: &HeaderMap) -> Option<Duration> {
    header(headers, "retry-after")?
        .trim()
        .parse::<u64>()
        .ok()
        .map(Duration::from_secs)
}

fn classify(status: u16, headers: &HeaderMap, body: &[u8]) -> (ApiKind, String) {
    let (exception, text) = wire::error_text(body);
    let message: String = text.chars().take(MESSAGE_LIMIT).collect();

    let primary = header(headers, "x-ratelimit-remaining").as_deref() == Some("0");
    let secondary = text.to_ascii_lowercase().contains("secondary rate");
    let limited = status == 429
        || (status == 403 && (primary || secondary || header(headers, "retry-after").is_some()));
    if limited {
        let class = if primary && !secondary {
            RateLimitClass::Primary
        } else {
            RateLimitClass::Secondary
        };
        let reset = primary.then(|| until_reset(headers)).flatten();
        let retry_after = retry_after(headers).or(reset);
        return (ApiKind::RateLimited { class, retry_after }, message);
    }
    let kind = match exception.as_deref() {
        Some(e) if e.contains("AgentExistsException") => ApiKind::RunnerExists,
        Some(e) if e.contains("AgentNotFoundException") => ApiKind::RunnerNotFound,
        Some(e) if e.contains("JobStillRunningException") => ApiKind::JobStillRunning,
        _ => match status {
            400 => ApiKind::BadRequest,
            401 => ApiKind::Unauthorized,
            404 => ApiKind::NotFound,
            409 => ApiKind::Conflict,
            _ => ApiKind::Other,
        },
    };
    (kind, message)
}

fn until_reset(headers: &HeaderMap) -> Option<Duration> {
    let reset: u64 = header(headers, "x-ratelimit-reset")?.parse().ok()?;
    let now = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_secs();
    reset.checked_sub(now).map(Duration::from_secs)
}

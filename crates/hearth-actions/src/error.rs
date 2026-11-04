//! What can go wrong, in terms a caller can act on.

use std::time::Duration;

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug)]
pub enum Error {
    /// A setting or argument this crate refuses before sending anything.
    Invalid(String),
    /// The request never produced a whole response.
    Transport {
        method: String,
        url: String,
        message: String,
    },
    /// GitHub answered with something other than what the call expects.
    Api(Box<ApiError>),
    /// GitHub's answer had the expected status but could not be read.
    Decode { url: String, message: String },
}

/// A response the call did not expect. `url` has no query or credentials.
#[derive(Debug, Clone)]
pub struct ApiError {
    pub method: String,
    pub url: String,
    pub status: u16,
    pub kind: ApiKind,
    pub activity_id: Option<String>,
    pub github_request_id: Option<String>,
    pub message: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApiKind {
    BadRequest,
    Unauthorized,
    NotFound,
    /// Another session holds the scale set, or a name is taken.
    Conflict,
    RunnerExists,
    RunnerNotFound,
    /// The runner is busy. It keeps its job.
    JobStillRunning,
    /// Still 401 after refreshing the session once.
    QueueTokenExpired,
    RateLimited {
        class: RateLimitClass,
        retry_after: Option<Duration>,
    },
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RateLimitClass {
    /// `X-RateLimit-Remaining: 0` without a secondary-limit message.
    Primary,
    Secondary,
}

impl Error {
    /// The kind of API error this is, if it is one.
    pub fn api_kind(&self) -> Option<ApiKind> {
        match self {
            Error::Api(e) => Some(e.kind),
            _ => None,
        }
    }
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::Invalid(m) => write!(f, "invalid: {m}"),
            Error::Transport {
                method,
                url,
                message,
            } => write!(f, "request {method} {url} failed: {message}"),
            Error::Api(e) => {
                write!(
                    f,
                    "request {} {} failed (status={}",
                    e.method, e.url, e.status
                )?;
                if let Some(id) = &e.activity_id {
                    write!(f, ", activity_id={id}")?;
                }
                if let Some(id) = &e.github_request_id {
                    write!(f, ", github_request_id={id}")?;
                }
                write!(f, ", kind={:?}): {}", e.kind, e.message)
            }
            Error::Decode { url, message } => write!(f, "cannot read response of {url}: {message}"),
        }
    }
}

impl std::error::Error for Error {}

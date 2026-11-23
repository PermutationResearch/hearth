use std::fmt;

/// The kinds matter to callers: the HTTP API (step 3) maps them to status
/// codes, and tests assert on them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    /// Not allowed, or the target does not exist and the caller may not learn
    /// whether it does.
    Denied(String),
    NotFound(String),
    /// Conflicts with existing state, e.g. a name already in use.
    Conflict(String),
    /// The request itself is malformed.
    Invalid(String),
    /// The host refused or failed the operation, or could not be reached.
    Host(String),
    Internal(String),
    /// A bearer token asked for something only a browser session may do.
    BrowserRequired(String),
    /// A browser session asked for something that needs a recent sign-in.
    RecentSignInRequired(String),
    /// Too many of these, too quickly.
    TooMany(String),
}

pub type Result<T> = std::result::Result<T, Error>;

impl Error {
    pub fn message(&self) -> &str {
        match self {
            Error::Denied(m)
            | Error::NotFound(m)
            | Error::Conflict(m)
            | Error::Invalid(m)
            | Error::Host(m)
            | Error::Internal(m)
            | Error::BrowserRequired(m)
            | Error::RecentSignInRequired(m)
            | Error::TooMany(m) => m,
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let kind = match self {
            Error::Denied(_) => "denied",
            Error::NotFound(_) => "not found",
            Error::Conflict(_) => "conflict",
            Error::Invalid(_) => "invalid",
            Error::Host(_) => "host",
            Error::Internal(_) => "internal",
            Error::BrowserRequired(_) | Error::RecentSignInRequired(_) => "denied",
            Error::TooMany(_) => "too many",
        };
        write!(f, "{kind}: {}", self.message())
    }
}

impl std::error::Error for Error {}

impl From<tokio_postgres::Error> for Error {
    fn from(err: tokio_postgres::Error) -> Self {
        if err.code() == Some(&tokio_postgres::error::SqlState::UNIQUE_VIOLATION) {
            return Error::Conflict(err.to_string());
        }
        Error::Internal(format!("database: {err}"))
    }
}

impl From<deadpool_postgres::PoolError> for Error {
    fn from(err: deadpool_postgres::PoolError) -> Self {
        Error::Internal(format!("database pool: {err}"))
    }
}

impl From<std::io::Error> for Error {
    fn from(err: std::io::Error) -> Self {
        Error::Internal(err.to_string())
    }
}

impl From<serde_json::Error> for Error {
    fn from(err: serde_json::Error) -> Self {
        Error::Internal(format!("json: {err}"))
    }
}

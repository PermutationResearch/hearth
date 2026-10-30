//! Text errors returned by host operations.

use std::fmt;

/// An error reported by the host manager.
///
/// Conversions from I/O and JSON errors retain their display text, not the
/// original error value or a source chain.
#[derive(Debug)]
pub struct Error(String);

/// A host operation's result.
pub type Result<T> = std::result::Result<T, Error>;

impl Error {
    /// Create an error from a diagnostic message.
    pub fn msg(message: impl Into<String>) -> Self {
        Error(message.into())
    }

    /// Borrow the diagnostic message.
    pub fn message(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Error {}

impl From<std::io::Error> for Error {
    fn from(err: std::io::Error) -> Self {
        Error(err.to_string())
    }
}

impl From<serde_json::Error> for Error {
    fn from(err: serde_json::Error) -> Self {
        Error(err.to_string())
    }
}

/// Return a host error containing a formatted diagnostic message.
#[macro_export]
macro_rules! bail {
    ($($arg:tt)*) => {
        return Err($crate::error::Error::msg(format!($($arg)*)))
    };
}

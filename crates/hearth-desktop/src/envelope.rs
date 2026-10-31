//! What every call prints: one JSON object with the format version, `ok`,
//! the command, and its `data` or `error`. A failure says whether anything
//! reached the desktop (`delivery`), and only one that certainly did not is
//! safe to try again: Hearth's own uncertain-call rule.

use serde::Serialize;
use serde_json::{Value, json};

/// The output format's version. Bumped by any change a caller could notice.
pub const VERSION: &str = "1";

/// How far an action got.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Delivery {
    /// Refused before anything was sent to the app or the display.
    NotDelivered,
    /// Sent, but no answer came back (a timeout, a lost bus): it may have
    /// happened.
    Uncertain,
    /// The app or display took it; nothing checked the result.
    Delivered,
    /// Taken, and the result was read back.
    Verified,
}

impl Delivery {
    /// Only an action that certainly never reached the desktop may be sent
    /// again without a person looking.
    pub fn retry_safe(self) -> bool {
        self == Delivery::NotDelivered
    }
}

/// Why a call failed. Each names what the agent can do next.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum Code {
    InvalidArgs,
    /// No desktop session is running for this person: `start` one.
    NoSession,
    /// The session or accessibility bus did not answer.
    BusUnavailable,
    AppNotFound,
    WindowNotFound,
    ElementNotFound,
    /// The reference belongs to an older snapshot, or its element is gone:
    /// take a new snapshot.
    StaleRef,
    /// Several windows match: name one.
    AmbiguousTarget,
    /// The element offers no way to do this (try `physical`, or another
    /// element).
    ActionNotSupported,
    ActionFailed,
    /// Refused by the driver's own rules (a key combination that leaves the
    /// app, a password field).
    PolicyDenied,
    Timeout,
    Internal,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Failure {
    pub code: Code,
    pub message: String,
    pub delivery: Delivery,
}

impl Failure {
    /// A failure before anything was sent: safe to retry.
    pub fn refused(code: Code, message: impl Into<String>) -> Self {
        Failure {
            code,
            message: message.into(),
            delivery: Delivery::NotDelivered,
        }
    }

    /// A failure after something may have reached the desktop.
    pub fn uncertain(code: Code, message: impl Into<String>) -> Self {
        Failure {
            code,
            message: message.into(),
            delivery: Delivery::Uncertain,
        }
    }
}

impl std::fmt::Display for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:?}: {}", self.code, self.message)
    }
}

impl std::error::Error for Failure {}

pub fn ok(command: &str, data: Value) -> Value {
    json!({"version": VERSION, "ok": true, "command": command, "data": data})
}

pub fn error(command: &str, failure: &Failure) -> Value {
    json!({
        "version": VERSION,
        "ok": false,
        "command": command,
        "error": {
            "code": failure.code,
            "message": failure.message,
            "delivery": failure.delivery,
            "retry": if failure.delivery.retry_safe() { "safe" } else { "unsafe" },
        }
    })
}

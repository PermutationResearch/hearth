//! Wire values for journal-backed workspace review.
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

/// Which captured coordinate system a comment addresses.
#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Side {
    Before,
    After,
}

/// Exact captured text and its source identity; never remapped to another snapshot.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Anchor {
    pub snapshot_seq: i64,
    pub snapshot_sha256: String,
    pub path: String,
    pub side: Side,
    pub line_start: u32,
    pub line_end: u32,
    pub quote: String,
}

/// Client-selected identity makes an unchanged retry idempotent.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct NewComment {
    pub id: Uuid,
    pub anchor: Anchor,
    pub body: String,
    #[serde(default)]
    pub task_id: Option<i64>,
}

/// The visible snapshot, hashed from its current canonical JSON payload.
#[derive(Clone, Debug, Serialize)]
pub struct Source {
    pub seq: i64,
    pub sha256: String,
    pub payload: Value,
}

/// Resolution is derived from the journal, independent of task state.
#[derive(Clone, Copy, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Open,
    Resolved,
}

/// Whether the captured text is still usable at the selected latest source.
#[derive(Clone, Copy, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Placement {
    Placed,
    Stale,
    Unavailable,
}

/// Source content is withheld when redaction or unavailable data invalidates the anchor.
#[derive(Clone, Debug, Serialize)]
pub struct Comment {
    pub id: Uuid,
    pub anchor: Option<Anchor>,
    pub body: Option<String>,
    pub task_id: Option<i64>,
    pub status: Status,
    pub created_by: Option<Uuid>,
    pub at: i64,
    pub placement: Placement,
}

/// A bounded recent projection; truncation never implies the full review was loaded.
#[derive(Clone, Debug, Serialize)]
pub struct Review {
    pub source: Option<Source>,
    pub current_source_seq: Option<i64>,
    pub comments: Vec<Comment>,
    pub truncated: bool,
}

/// A draft only: generating this value neither sends a message nor launches work.
#[derive(Clone, Debug, Serialize)]
pub struct Context {
    pub text: String,
    pub comments: Vec<Comment>,
    pub truncated: bool,
}

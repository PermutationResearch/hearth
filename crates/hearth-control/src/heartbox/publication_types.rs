//! Immutable canonical target bindings and durable publication observations.
use crate::fleet::integration::Verification;
use crate::{Error, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Project {
    pub name: String,
    pub machine: Uuid,
    pub repository: String,
    pub target_ref: String,
    pub artifact_root: String,
    pub verification: Verification,
}
impl Project {
    pub fn validate(&self) -> Result<()> {
        let absolute = |p: &str| {
            p.starts_with('/')
                && p != "/"
                && p.len() <= 4096
                && !p.chars().any(char::is_control)
                && !p.split('/').any(|s| matches!(s, "." | ".."))
        };
        if self.name.is_empty()
            || self.name.len() > 100
            || !self
                .name
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"_-".contains(&c))
            || self.machine.is_nil()
            || !absolute(&self.repository)
            || !absolute(&self.artifact_root)
            || self.artifact_root == self.repository
            || self
                .artifact_root
                .starts_with(&format!("{}/", self.repository.trim_end_matches('/')))
            || !self.target_ref.starts_with("refs/heads/")
            || self.target_ref.len() > 256
            || self.target_ref.chars().any(char::is_control)
            || self.verification.script.trim().is_empty()
            || self.verification.script.len() > 65536
            || self.verification.script.contains('\0')
            || !(1..=3600).contains(&self.verification.timeout_secs)
        {
            return Err(Error::Invalid("Heartbox project requires an operator-bound canonical machine, normalized paths, branch and bounded verification".into()));
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct Publication {
    pub id: Uuid,
    pub session_id: Uuid,
    pub owner_id: Uuid,
    pub team_id: Uuid,
    pub team: String,
    pub login: String,
    pub uid: u32,
    pub epoch: i64,
    pub review_id: Option<Uuid>,
    pub reverse_of: Option<Uuid>,
    pub project: Project,
    pub state: String,
    pub cancel_requested: bool,
    pub observation_cancel_requested: bool,
    pub artifact_receipt: Option<Value>,
    pub evidence: Option<Value>,
    pub receipt: Option<Value>,
    pub error: Option<String>,
    pub deadline_at_ms: u64,
    pub created_at_ms: u64,
    pub updated_at_ms: u64,
    #[serde(skip)]
    pub request_sha256: String,
}
impl Publication {
    pub fn busy(&self) -> bool {
        matches!(
            self.state.as_str(),
            "queued" | "preparing" | "verified" | "reconciling" | "uncertain"
        )
    }
}

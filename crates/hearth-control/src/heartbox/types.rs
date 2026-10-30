//! Durable standalone Heartbox records; native effects remain runtime-owned.
use crate::fleet::heartbox::HeartboxConfig;
use crate::{Error, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

pub const MAX_SEED_BYTES: usize = 64 * 1024 * 1024;
pub const MAX_CAPTURE_BYTES: usize = 4 * 1024 * 1024;
pub const MAX_ARCHIVE_BYTES: usize = 2 * 1024 * 1024;
pub const PREVIEW_BYTES: usize = 16 * 1024;
pub const MAX_CHUNK_BYTES: usize = 1024 * 1024;

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Settings {
    pub image: String,
    #[serde(default = "default_vcpus")]
    pub vcpus: u8,
    #[serde(default = "default_memory")]
    pub mem_mib: u32,
    pub disk_gib: Option<u32>,
    pub region: Option<String>,
    #[serde(default = "default_sessions")]
    pub max_sessions: u32,
    #[serde(default = "default_timeout")]
    pub max_timeout_secs: u32,
    #[serde(default)]
    pub projects: Vec<super::publication_types::Project>,
}
impl Settings {
    pub fn validate(&self) -> Result<()> {
        self.native().validate()?;
        let mut names = std::collections::HashSet::new();
        for project in &self.projects {
            project.validate()?;
            if !names.insert(&project.name) {
                return Err(Error::Invalid(
                    "duplicate Heartbox publication project".into(),
                ));
            }
        }
        if !(1..=32).contains(&self.max_sessions) || !(1..=3600).contains(&self.max_timeout_secs) {
            return Err(Error::Invalid(
                "Heartbox limits require 1..=32 sessions and 1..=3600 seconds".into(),
            ));
        }
        Ok(())
    }
    pub fn native(&self) -> HeartboxConfig {
        HeartboxConfig {
            image: self.image.clone(),
            vcpus: self.vcpus,
            mem_mib: self.mem_mib,
            disk_gib: self.disk_gib,
            region: self.region.clone(),
        }
    }
}
#[derive(Clone, Debug)]
pub struct NewSession {
    pub id: Uuid,
    pub team: String,
    pub seed_head: String,
    pub bundle: Vec<u8>,
}
/// A persisted Heartbox session lifecycle state.
#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SessionState {
    Creating,
    Initializing,
    Ready,
    Uncertain,
    Destroying,
    Destroyed,
}

impl SessionState {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Creating => "creating",
            Self::Initializing => "initializing",
            Self::Ready => "ready",
            Self::Uncertain => "uncertain",
            Self::Destroying => "destroying",
            Self::Destroyed => "destroyed",
        }
    }
}

impl PartialEq<&str> for SessionState {
    fn eq(&self, other: &&str) -> bool {
        self.as_str() == *other
    }
}

/// States the runtime may report via `lifecycle`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LifecycleState {
    Initializing,
    Ready,
    Uncertain,
}

impl LifecycleState {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Initializing => "initializing",
            Self::Ready => "ready",
            Self::Uncertain => "uncertain",
        }
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct Session {
    pub id: Uuid,
    pub resource_id: Uuid,
    pub owner_id: Uuid,
    pub team_id: Uuid,
    pub team: String,
    pub login: String,
    pub uid: u32,
    pub epoch: i64,
    pub state: SessionState,
    pub seed_head: String,
    pub image: String,
    pub vcpus: u8,
    pub mem_mib: u32,
    pub disk_gib: Option<u32>,
    pub region: Option<String>,
    pub generation: i64,
    pub active_command: Option<Uuid>,
    pub last_artifact: Option<Uuid>,
    pub destroy_receipt: Option<Value>,
    pub error: Option<String>,
    pub created_at_ms: u64,
    pub updated_at_ms: u64,
    #[serde(skip)]
    pub request_sha256: String,
}
impl Session {
    pub fn workdir(&self) -> String {
        format!("{}/.heartbox/workspace", crate::people::home(&self.login))
    }
    pub fn native(&self) -> HeartboxConfig {
        HeartboxConfig {
            image: self.image.clone(),
            vcpus: self.vcpus,
            mem_mib: self.mem_mib,
            disk_gib: self.disk_gib,
            region: self.region.clone(),
        }
    }
}
#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum CommandKind {
    Initialize,
    Exec,
    Read,
    Write,
    Diff,
    Collect,
    Review,
}
impl CommandKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Initialize => "initialize",
            Self::Exec => "exec",
            Self::Read => "read",
            Self::Write => "write",
            Self::Diff => "diff",
            Self::Collect => "collect",
            Self::Review => "review",
        }
    }
    pub const fn changes_generation(self) -> bool {
        matches!(self, Self::Exec | Self::Write)
    }
}
#[derive(Clone, Debug)]
pub struct OperationRequest {
    pub id: Uuid,
    pub kind: CommandKind,
    pub payload: Value,
    pub timeout_secs: u32,
}
#[derive(Clone, Debug, Serialize)]
pub struct Command {
    pub id: Uuid,
    pub session_id: Uuid,
    pub epoch: i64,
    pub generation: i64,
    pub kind: CommandKind,
    pub state: String,
    pub cancel_requested: bool,
    pub timeout_secs: u32,
    pub exit_code: Option<i32>,
    pub timed_out: bool,
    pub cancelled: bool,
    pub dropped_bytes: usize,
    pub group_started: bool,
    pub cleanup_confirmed: bool,
    pub stdout_base64: String,
    pub stderr_base64: String,
    pub stdout_bytes: usize,
    pub stderr_bytes: usize,
    pub error: Option<String>,
    pub artifact_id: Option<Uuid>,
    pub created_at_ms: u64,
    pub updated_at_ms: u64,
    #[serde(skip)]
    pub payload: Value,
    #[serde(skip)]
    pub request_sha256: String,
}
#[derive(Clone, Debug, Serialize)]
pub struct Artifact {
    pub id: Uuid,
    pub session_id: Uuid,
    pub command_id: Uuid,
    pub generation: i64,
    pub sha256: String,
    pub total_bytes: usize,
    pub manifest: Value,
}

fn default_vcpus() -> u8 {
    1
}
fn default_memory() -> u32 {
    512
}
fn default_sessions() -> u32 {
    4
}
fn default_timeout() -> u32 {
    600
}

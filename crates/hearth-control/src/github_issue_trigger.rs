//! Operator-configured GitHub issue-label delivery into a teammate inbox.
use std::path::PathBuf;

use serde::Deserialize;
use uuid::Uuid;

use crate::{Error, Result};

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Settings {
    pub repository_id: i64,
    pub label: String,
    pub team: String,
    pub teammate: String,
    pub runs_as: Uuid,
    pub secret_file: PathBuf,
}

/// The secret is kept out of Debug and never returned by the API.
pub struct Trigger {
    pub(crate) settings: Settings,
    pub(crate) secret: Vec<u8>,
}

impl Trigger {
    pub fn load(settings: Settings) -> Result<Self> {
        if settings.repository_id <= 0
            || settings.label.trim().is_empty()
            || settings.label.len() > 255
            || settings.team.trim().is_empty()
            || settings.teammate.trim().is_empty()
            || !settings.secret_file.is_absolute()
        {
            return Err(Error::Invalid(
                "invalid GitHub issue trigger settings".into(),
            ));
        }
        let mut secret = std::fs::read(&settings.secret_file)
            .map_err(|e| Error::Invalid(format!("cannot read GitHub webhook secret: {e}")))?;
        if secret.ends_with(b"\n") {
            secret.pop();
            if secret.ends_with(b"\r") {
                secret.pop();
            }
        }
        if secret.len() < 16 || secret.len() > 1024 {
            return Err(Error::Invalid(
                "GitHub webhook secret must be 16 to 1024 bytes".into(),
            ));
        }
        Ok(Self { settings, secret })
    }
}

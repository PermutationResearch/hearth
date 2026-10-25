//! Runs a fixed, offline proof helper without accepting wallet signing keys.

use std::path::PathBuf;
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use serde::Deserialize;
use serde_json::json;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::Command;
use tokio::sync::{oneshot, watch};

use super::supervisor::Runtime;
use crate::{Error, Result};

/// Operator-configured EOA verifier. Arguments are fixed configuration, never request data.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProofVerifier {
    pub program: PathBuf,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(skip)]
    runtime: Arc<Runtime>,
}

impl ProofVerifier {
    pub fn new(program: PathBuf, args: Vec<String>) -> Self {
        Self {
            program,
            args,
            runtime: Arc::default(),
        }
    }

    /// Verify ownership offline. Dropping this future cancels the supervised child.
    ///
    /// # Errors
    /// Returns an infrastructure error for an unavailable or malformed helper.
    pub async fn verify(&self, address: &str, message: &str, signature: &str) -> Result<bool> {
        if !self.program.is_absolute() || signature.len() > 8192 || message.len() > 4096 {
            return Err(Error::Invalid(
                "invalid wallet proof or verifier configuration".into(),
            ));
        }
        let body = serde_json::to_vec(
            &json!({"address":address,"message":message,"signature":signature}),
        )?;
        if body.len() > 16_384 {
            return Err(Error::Invalid("wallet proof is too large".into()));
        }
        self.runtime
            .verify(self.program.clone(), self.args.clone(), body)
            .await
    }

    /// Stop accepting proofs, cancel pending work, and join every owned child and task.
    ///
    /// # Errors
    /// Returns an infrastructure error if the supervisor task failed.
    pub async fn shutdown(&self) -> Result<()> {
        self.runtime.shutdown().await
    }
}

pub(super) async fn verify_child(
    program: PathBuf,
    args: Vec<String>,
    body: Vec<u8>,
    mut cancelled: oneshot::Receiver<()>,
    mut stopping: watch::Receiver<bool>,
) -> Result<bool> {
    if *stopping.borrow()
        || matches!(
            cancelled.try_recv(),
            Err(oneshot::error::TryRecvError::Closed)
        )
    {
        return Err(Error::Internal("wallet verification cancelled".into()));
    }
    let mut child = Command::new(program)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .map_err(|error| Error::Internal(format!("wallet verifier launch: {error}")))?;
    let operation = async {
        let mut stdin = child
            .stdin
            .take()
            .ok_or_else(|| Error::Internal("wallet verifier stdin unavailable".into()))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| Error::Internal("wallet verifier stdout unavailable".into()))?;
        stdin
            .write_all(&body)
            .await
            .map_err(|_| Error::Internal("wallet verifier input failed".into()))?;
        drop(stdin);
        let mut output = Vec::new();
        stdout
            .take(1025)
            .read_to_end(&mut output)
            .await
            .map_err(|_| Error::Internal("wallet verifier output failed".into()))?;
        if output.len() > 1024 {
            return Err(Error::Internal(
                "wallet verifier output exceeded its limit".into(),
            ));
        }
        let status = child
            .wait()
            .await
            .map_err(|_| Error::Internal("wallet verifier wait failed".into()))?;
        if !status.success() {
            return Err(Error::Internal("wallet verifier failed".into()));
        }
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Verified {
            valid: bool,
        }
        serde_json::from_slice::<Verified>(&output)
            .map(|value| value.valid)
            .map_err(|_| Error::Internal("wallet verifier returned an invalid response".into()))
    };
    let result = tokio::select! {
        result = tokio::time::timeout(Duration::from_secs(10), operation) => {
            result.unwrap_or_else(|_| Err(Error::Internal("wallet verifier timed out".into())))
        }
        _ = &mut cancelled => Err(Error::Internal("wallet verification cancelled".into())),
        _ = stopping.changed() => Err(Error::Internal("wallet verification cancelled".into())),
    };
    // This task belongs to the supervisor, so requester cancellation cannot drop cleanup.
    if !matches!(child.try_wait(), Ok(Some(_))) {
        let stopped = child.kill().await;
        let joined = child.wait().await;
        stopped.map_err(|_| Error::Internal("wallet verifier stop failed".into()))?;
        joined.map_err(|_| Error::Internal("wallet verifier join failed".into()))?;
    }
    result
}

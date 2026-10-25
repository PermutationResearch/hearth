//! One admitted machine-command boundary shared by persistent and disposable
//! execution. Implementations own identity checks, cancellation and process
//! cleanup; a lost remote reply must remain an uncertain [`Output`].
use std::time::Duration;

use tokio::sync::watch;

use crate::Result;
use crate::sshexec::{AgentKey, Output, SshTarget};

/// Execute a command in the already authorized machine environment.
///
/// `target` supplies the persistent SSH binding for [`AgentKey`]. Other
/// transports must bind their execution environment and initiating person
/// independently; accepting a target does not grant any authority by itself.
#[async_trait::async_trait]
pub trait MachineCommand: Send + Sync {
    async fn run(
        &self,
        target: &SshTarget,
        script: &str,
        stdin: Option<Vec<u8>>,
        timeout: Duration,
        cancel: &mut watch::Receiver<bool>,
    ) -> Result<Output>;
}

#[async_trait::async_trait]
impl MachineCommand for AgentKey {
    async fn run(
        &self,
        target: &SshTarget,
        script: &str,
        stdin: Option<Vec<u8>>,
        timeout: Duration,
        cancel: &mut watch::Receiver<bool>,
    ) -> Result<Output> {
        AgentKey::run(self, target, script, stdin, timeout, cancel).await
    }
}

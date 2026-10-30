//! Explicit machine refresh of bounded, code-adjacent specification snapshots.
use super::{MachineCommand, Outcome};
use crate::specs;
use crate::sshexec::SshTarget;
use serde_json::Value;
use tokio::sync::watch;

/// Read a complete project snapshot through an already-authorized machine boundary.
pub async fn refresh(
    key: &dyn MachineCommand,
    target: &SshTarget,
    workdir: &str,
    args: &Value,
    cancel: &mut watch::Receiver<bool>,
) -> Outcome {
    if !args.as_object().is_some_and(serde_json::Map::is_empty) {
        return Outcome::error(
            "spec_refresh takes an empty argument object; the thread workdir is fixed",
        );
    }
    let command = crate::sshexec::group_script("/", &specs::script(workdir));
    let result = key
        .run(target, &command, None, specs::TIMEOUT, cancel)
        .await;
    match result.and_then(|output| specs::from_output(&output)) {
        Ok(snapshot) => match serde_json::to_string(&snapshot) {
            Ok(text) => Outcome::ok(text),
            Err(error) => Outcome::error(error.to_string()),
        },
        Err(error) => Outcome::error(error.to_string()),
    }
}

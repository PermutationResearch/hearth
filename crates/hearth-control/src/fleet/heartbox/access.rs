//! Application composition of native lifecycle and authenticated person-bound execution.
use super::{HeartboxCreate, HeartboxExecution, HeartboxHost};
use crate::Result;
use crate::auth::IdentityProvider;
use crate::hostrpc::HostRpc;
use crate::http::App;
use crate::registry::Machine;
use crate::sshexec::Output;
use tokio::sync::watch;
use uuid::Uuid;

#[async_trait::async_trait]
impl<R: HostRpc + 'static, P: IdentityProvider + 'static> HeartboxHost for App<R, P> {
    async fn create(&self, request: HeartboxCreate) -> Result<Machine> {
        self.control.create_heartbox(request).await
    }
    async fn observe(&self, user: Uuid, team: &str, id: Uuid) -> Result<Option<Machine>> {
        self.control.observe_heartbox(user, team, id).await
    }
    async fn start(&self, user: Uuid, team: &str, id: Uuid) -> Result<Machine> {
        self.control.start_heartbox(user, team, id).await
    }
    async fn stop(&self, user: Uuid, team: &str, id: Uuid) -> Result<Machine> {
        self.control.stop_heartbox(user, team, id).await
    }
    async fn destroy(&self, user: Uuid, team: &str, id: Uuid) -> Result<()> {
        self.control.destroy_heartbox(user, team, id).await
    }
    async fn execute(
        &self,
        request: HeartboxExecution,
        cancel: &mut watch::Receiver<bool>,
    ) -> Result<Output> {
        self.control
            .heartbox_binding(request.user, &request.team, request.resource)
            .await?;
        self.control
            .require_heartbox_current(request.attempt)
            .await?;
        self.threads.execute_heartbox(request, cancel).await
    }
}

//! Owned session ingress. Implementations must retain the process accounting owner.
use super::*;
use hearth_guest_session::LaunchBinding;

/// Per-session lifecycle seam, composed only by the control-plane operator.
/// Implementations must authenticate root-signed HTTP metadata using the exact
/// boot/key and binding, and match grant scope to this lease before routing.
#[async_trait::async_trait]
pub trait NativeGatewayFactory: Send + Sync {
    async fn open(
        &self,
        lease: &SessionLease,
        binding: &LaunchBinding,
        trust: &NativeMachineTrust,
    ) -> Result<Box<dyn NativeGatewaySession>>;
}

/// Holds its minted grant, ingress listener and one session's gateway workers.
/// It must share the single process-owned accounting manager; a runner owner is
/// not an accounting process owner. No native lifecycle receipt comes from here.
#[async_trait::async_trait]
pub trait NativeGatewaySession: Send {
    /// A scoped short-lived secret. It must never enter a journal or Debug output.
    fn token(&self) -> &str;
    /// Immutable credential deadline; renewal of DB/root leases does not extend it.
    /// The first production profile must end and clean up by this deadline.
    fn expires_at_unix(&self) -> i64;
    /// Revoke admission, close ingress and join every own gateway worker and
    /// settlement. Return Err for lost/unknown accounting or a failed join.
    async fn shutdown(self: Box<Self>) -> Result<()>;
}

/// Scope equality is checked before a gateway grant can be delivered to a guest.
/// This structural check alone grants no execution or accounting authority.
pub fn validate_gateway_scope(
    scope: &SessionScope,
    binding: &LaunchBinding,
    trust: &NativeMachineTrust,
) -> Result<()> {
    if scope.machine != trust.machine()
        || binding.machine != scope.machine
        || binding.team != scope.team
        || binding.person != scope.person
        || binding.thread != scope.thread
        || binding.run != scope.run
        || u64::try_from(scope.epoch).ok() != Some(binding.epoch)
        || i32::try_from(binding.uid.get()).ok() != Some(scope.uid)
        || binding.login != scope.login
        || binding.workspace != scope.workspace
        || binding.model_route != scope.model_route
    {
        return Err(Error::Denied(
            "native gateway scope differs from the durable session".into(),
        ));
    }
    Ok(())
}

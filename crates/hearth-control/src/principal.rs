use uuid::Uuid;

/// Who is asking. `User` comes from a verified session; `LocalAdmin` is the
/// `hearth-control` CLI run by root on the control plane host; `System` is
/// the control plane acting on its own (the idle sweep). `System` passes no
/// authorization check: only internal code paths that never take a request
/// use it, and everything it does is audited as `system`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Principal {
    User { id: Uuid, instance_admin: bool },
    LocalAdmin,
    System,
}

impl Principal {
    pub fn user_id(&self) -> Option<Uuid> {
        match self {
            Principal::User { id, .. } => Some(*id),
            Principal::LocalAdmin | Principal::System => None,
        }
    }
}

use uuid::Uuid;

/// Who is asking. Step 3 builds `User` from a verified session; `LocalAdmin`
/// is the `hearth-control` CLI run by root on the control plane host.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Principal {
    User { id: Uuid, instance_admin: bool },
    LocalAdmin,
}

impl Principal {
    pub fn user_id(&self) -> Option<Uuid> {
        match self {
            Principal::User { id, .. } => Some(*id),
            Principal::LocalAdmin => None,
        }
    }
}

use serde_json::Value;
use uuid::Uuid;

use crate::Result;
use crate::db::GenericClient;
use crate::principal::Principal;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Ok,
    Denied,
    Failed,
}

impl Outcome {
    fn as_str(self) -> &'static str {
        match self {
            Outcome::Ok => "ok",
            Outcome::Denied => "denied",
            Outcome::Failed => "failed",
        }
    }
}

/// One audit row. `team`, `machine` and `host` are ids only: the row must
/// still make sense after those are deleted.
#[derive(Clone, Debug)]
pub struct Event<'a> {
    pub actor: &'a Principal,
    pub action: &'a str,
    pub outcome: Outcome,
    pub team: Option<Uuid>,
    pub machine: Option<Uuid>,
    pub host: Option<Uuid>,
    pub detail: Value,
}

/// Record successful database changes in their transaction. Record denials
/// and failures separately, so rolling back the operation preserves them.
/// Inside a transaction, make this the last statement before commit: the row
/// takes the audit chain head's lock (migration 27), which every other audit
/// writer waits on until this transaction ends.
pub async fn record(client: &impl GenericClient, event: Event<'_>) -> Result<()> {
    let (kind, user) = match event.actor {
        Principal::User { id, .. } => ("user", Some(*id)),
        Principal::LocalAdmin => ("local_admin", None),
        Principal::System => ("system", None),
    };
    let mut detail = event.detail;
    if let (Some(session), Some(fields)) = (event.actor.session_kind(), detail.as_object_mut()) {
        fields.insert("session".into(), session.into());
    }
    client
        .execute(
            "INSERT INTO audit_events
                (actor_kind, actor_user_id, action, team_id, machine_id, host_id, outcome, detail)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8)",
            &[
                &kind,
                &user,
                &event.action,
                &event.team,
                &event.machine,
                &event.host,
                &event.outcome.as_str(),
                &detail,
            ],
        )
        .await?;
    Ok(())
}

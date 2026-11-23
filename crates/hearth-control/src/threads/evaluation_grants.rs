//! Person-scoped funding for a dedicated evaluation-only service.

use super::*;
use crate::evaluation_funding::{self, GrantView, NewGrant, Purpose, Scope};

/// A person selects a machine and a pinned model route, never a provider key.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NewEvaluationGrant {
    pub machine: String,
    pub model: String,
    pub token_limit: i64,
    pub thread_token_limit: i64,
    pub lifetime_secs: i64,
}

impl Threads {
    pub(super) fn evaluation_scope(&self, thread: &Thread, purpose: Purpose) -> Scope {
        Scope {
            thread: thread.id,
            team: thread.team_id,
            machine: thread.machine_id,
            user: thread.started_by,
            purpose,
            eval_run: None,
        }
    }

    fn require_evaluation_runtime(&self) -> Result<()> {
        if !self.inner.models.evaluation_grants_required() {
            return Err(Error::Conflict(
                "evaluation grants require an isolated evaluation-only runtime".into(),
            ));
        }
        Ok(())
    }

    /// Issue one explicit allowance for the signed-in machine editor.
    pub async fn issue_evaluation_grant<R: HostRpc>(
        &self,
        control: &Control<R>,
        who: &Principal,
        team: &str,
        request: NewEvaluationGrant,
    ) -> Result<GrantView> {
        who.require_recent_sign_in("Issuing an evaluation grant")?;
        self.require_evaluation_runtime()?;
        let user = who
            .user_id()
            .ok_or_else(|| Error::Denied("evaluation funding needs a signed-in person".into()))?;
        let (machine, _, target) = control
            .machine_for(who, team, &request.machine, Action::CreateThread)
            .await?;
        let model = self.inner.models.get(&request.model).ok_or_else(|| {
            Error::Invalid("name an explicitly configured evaluation model".into())
        })?;
        if model.config.context_window_tokens.is_none() {
            return Err(Error::Invalid(
                "evaluation model needs a trusted full-call context_window_tokens bound".into(),
            ));
        }
        let mut client = self.inner.pool.get().await?;
        let tx = client.transaction().await?;
        let grant = evaluation_funding::issue(
            &tx,
            machine.team_id,
            user,
            machine.id,
            &model.evaluation_binding(),
            &NewGrant {
                token_limit: request.token_limit,
                thread_token_limit: request.thread_token_limit,
                lifetime_secs: request.lifetime_secs,
            },
        )
        .await?;
        control
            .audit_in(
                &tx,
                who,
                Action::CreateThread,
                crate::audit::Outcome::Ok,
                target,
                json!({"op":"evaluation_grant.issue", "grant":grant.id,
                       "token_limit":grant.token_limit,
                       "thread_token_limit":grant.thread_token_limit,
                       "model_binding":grant.model_binding}),
            )
            .await?;
        tx.commit().await?;
        Ok(grant)
    }

    /// Read the caller's own grants; team membership does not share funding.
    pub async fn evaluation_grants<R: HostRpc>(
        &self,
        control: &Control<R>,
        who: &Principal,
        team: &str,
    ) -> Result<Vec<GrantView>> {
        self.require_evaluation_runtime()?;
        let user = who
            .user_id()
            .ok_or_else(|| Error::Denied("evaluation funding needs a signed-in person".into()))?;
        let team = control.team_for(who, team, Action::ViewTeam).await?;
        let client = self.inner.pool.get().await?;
        evaluation_funding::list(&*client, team.id, user).await
    }

    /// Revoke the caller's grant without releasing unknown reservations.
    pub async fn revoke_evaluation_grant<R: HostRpc>(
        &self,
        control: &Control<R>,
        who: &Principal,
        team: &str,
        id: Uuid,
    ) -> Result<GrantView> {
        self.require_evaluation_runtime()?;
        let user = who
            .user_id()
            .ok_or_else(|| Error::Denied("evaluation funding needs a signed-in person".into()))?;
        let team = control.team_for(who, team, Action::ViewTeam).await?;
        let mut client = self.inner.pool.get().await?;
        let tx = client.transaction().await?;
        let grant = evaluation_funding::revoke(&tx, team.id, user, id).await?;
        control
            .audit_in(
                &tx,
                who,
                Action::CreateThread,
                crate::audit::Outcome::Ok,
                crate::service::Target {
                    team: Some(team.id),
                    machine: Some(grant.machine_id),
                    host: None,
                },
                json!({"op":"evaluation_grant.revoke", "grant":id}),
            )
            .await?;
        tx.commit().await?;
        Ok(grant)
    }
}

//! Team approval rules through the API (docs/plans/approval-rules.md, phase
//! 1). Members list their team's rules, so a person can see why a call
//! waited; a team's admins add and remove them. No tool touches them, so the
//! agent cannot change them. The audit records which rule changed and its
//! decision, never its command or reason.

use serde_json::{Value, json};

use super::{Control, Target};
use crate::Result;
use crate::approval_rules::{self, NewRule};
use crate::audit::Outcome;
use crate::authz::Action;
use crate::hostrpc::HostRpc;
use crate::principal::Principal;
use crate::registry::Team;

fn scope(team: &Team) -> Target {
    Target {
        team: Some(team.id),
        ..Target::default()
    }
}

impl<R: HostRpc> Control<R> {
    /// The team's active rules, for its members.
    pub async fn approval_rules(&self, who: &Principal, team_slug: &str) -> Result<Value> {
        let team = self.visible_team(who, team_slug).await?;
        self.require(who, Action::ViewTeam, scope(&team)).await?;
        let client = self.pool.get().await?;
        approval_rules::listing(&*client, team.id).await
    }

    /// Add a rule (team admins and owners). `tools` are the tools this
    /// control plane offers its threads: a rule naming another is refused.
    pub async fn add_approval_rule(
        &self,
        who: &Principal,
        team_slug: &str,
        new: &NewRule,
        threads: &crate::threads::Threads,
    ) -> Result<Value> {
        let team = self.visible_team(who, team_slug).await?;
        self.require(who, Action::ManageApprovalRules, scope(&team))
            .await?;
        let names = threads.tool_names();
        #[cfg(feature = "script-exec")]
        let names = {
            let mut names = names;
            names.extend(threads.gateway_names_for_team(team.id));
            names
        };
        let names: Vec<&str> = names.iter().map(String::as_str).collect();
        let rule = approval_rules::check(new, &names)?;
        let mut client = self.pool.get().await?;
        let tx = client.transaction().await?;
        let id = approval_rules::add(&tx, team.id, &rule, who.user_id()).await?;
        self.audit_in(
            &tx,
            who,
            Action::ManageApprovalRules,
            Outcome::Ok,
            scope(&team),
            json!({"op": "add", "rule": id, "decision": rule.decision.name()}),
        )
        .await?;
        tx.commit().await?;
        approval_rules::listing(&*client, team.id).await
    }

    /// Remove a rule (team admins and owners). It stops applying at the
    /// next call of every thread of the team.
    pub async fn remove_approval_rule(
        &self,
        who: &Principal,
        team_slug: &str,
        id: i64,
    ) -> Result<()> {
        let team = self.visible_team(who, team_slug).await?;
        self.require(who, Action::ManageApprovalRules, scope(&team))
            .await?;
        let mut client = self.pool.get().await?;
        let tx = client.transaction().await?;
        let rule = approval_rules::remove(&tx, team.id, id, who.user_id()).await?;
        self.audit_in(
            &tx,
            who,
            Action::ManageApprovalRules,
            Outcome::Ok,
            scope(&team),
            json!({"op": "remove", "rule": id, "decision": rule.decision.name()}),
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }
}

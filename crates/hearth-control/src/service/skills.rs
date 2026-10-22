//! Team skills through the API (docs/plans/skills.md, phases 1 and 2).
//! Members read their team's skills and write drafts; a team's admins publish
//! a draft, on the run the eval gate found for it, and retire versions. The
//! audit records which version moved and the run it was published on, never
//! its text.

use serde_json::{Value, json};
use uuid::Uuid;

use super::{Control, Target};
use crate::audit::Outcome;
use crate::authz::Action;
use crate::hostrpc::HostRpc;
use crate::principal::Principal;
use crate::registry::Team;
use crate::skills::{self, SkillCheck};
use crate::{Error, Result};

fn scope(team: &Team) -> Target {
    Target {
        team: Some(team.id),
        ..Target::default()
    }
}

impl<R: HostRpc> Control<R> {
    /// The team's skills, every version, for its members; `can_manage` says
    /// whether the caller may publish and retire.
    pub async fn team_skills(&self, who: &Principal, team_slug: &str) -> Result<Value> {
        let team = self.visible_team(who, team_slug).await?;
        self.require(who, Action::ViewTeam, scope(&team)).await?;
        let manages = self
            .require_quietly(who, Action::ManageSkills, scope(&team))
            .await?;
        let client = self.pool.get().await?;
        let mut view = skills::listing(&**client, team.id).await?;
        view["can_manage"] = json!(manages);
        Ok(view)
    }

    /// Write a draft, the next version of its name (any member).
    pub async fn add_skill_draft(
        &self,
        who: &Principal,
        team_slug: &str,
        draft: &skills::Draft,
    ) -> Result<Value> {
        let draft = skills::check_draft(&draft.name, &draft.description, &draft.body)?;
        let team = self.visible_team(who, team_slug).await?;
        self.require(who, Action::DraftSkill, scope(&team)).await?;
        let mut client = self.pool.get().await?;
        let tx = client.transaction().await?;
        let (id, version) = skills::create_draft(&*tx, team.id, who.user_id(), &draft).await?;
        self.audit_in(
            &*tx,
            who,
            Action::DraftSkill,
            Outcome::Ok,
            scope(&team),
            json!({"skill": id, "name": draft.name, "version": version,
                   "chars": draft.body.chars().count()}),
        )
        .await?;
        tx.commit().await?;
        Ok(json!({"id": id, "name": draft.name, "version": version, "state": "draft"}))
    }

    /// Publish a draft (team admins and owners) on the run the eval gate found
    /// for this very version (`Threads::skill_check`), retiring the version of
    /// the same name it replaces.
    pub async fn publish_skill(
        &self,
        who: &Principal,
        team_slug: &str,
        id: Uuid,
        check: &SkillCheck,
    ) -> Result<Value> {
        if check.id != id {
            return Err(Error::Internal(
                "the eval check is for another skill version".into(),
            ));
        }
        let team = self.visible_team(who, team_slug).await?;
        self.require(who, Action::ManageSkills, scope(&team))
            .await?;
        let mut client = self.pool.get().await?;
        let tx = client.transaction().await?;
        skills::publish(
            &*tx,
            team.id,
            id,
            check.run,
            &check.candidate,
            who.user_id(),
        )
        .await?;
        self.audit_in(
            &*tx,
            who,
            Action::ManageSkills,
            Outcome::Ok,
            scope(&team),
            json!({"op": "publish", "skill": id, "eval_run": check.run}),
        )
        .await?;
        tx.commit().await?;
        self.team_skills(who, team_slug).await
    }

    /// Retire a draft or a published version (team admins and owners).
    pub async fn retire_skill(&self, who: &Principal, team_slug: &str, id: Uuid) -> Result<Value> {
        let team = self.visible_team(who, team_slug).await?;
        self.require(who, Action::ManageSkills, scope(&team))
            .await?;
        let mut client = self.pool.get().await?;
        let tx = client.transaction().await?;
        skills::retire(&*tx, team.id, id, who.user_id()).await?;
        self.audit_in(
            &*tx,
            who,
            Action::ManageSkills,
            Outcome::Ok,
            scope(&team),
            json!({"op": "retire", "skill": id}),
        )
        .await?;
        tx.commit().await?;
        self.team_skills(who, team_slug).await
    }
}

//! Curated notes through the API (docs/plans/notes.md, phases 1 and 2).
//! Members read their team's notes and a team's admins write them; each
//! person reads and writes their own. Proposals an agent made go to the
//! people who may write those notes, who accept or decline them. The audit
//! records which entry or proposal changed and its length, never its text.

use serde_json::{Value, json};
use uuid::Uuid;

use super::{Control, Target};
use crate::audit::{self, Event, Outcome};
use crate::authz::Action;
use crate::hostrpc::HostRpc;
use crate::notes::{self, Decision, Kind, TeamNoteCheck};
use crate::principal::Principal;
use crate::registry::Team;
use crate::{Error, Result};

fn person(who: &Principal) -> Result<Uuid> {
    who.user_id()
        .ok_or_else(|| Error::Denied("person notes belong to a signed-in person".into()))
}

fn scope(team: &Team) -> Target {
    Target {
        team: Some(team.id),
        ..Target::default()
    }
}

fn verb(decision: &Decision) -> &'static str {
    match decision {
        Decision::Accept(_) => "accept",
        Decision::Decline => "decline",
    }
}

impl<R: HostRpc> Control<R> {
    /// The team's notes, for its members, with the proposals the caller
    /// may decide (none for a member).
    pub async fn team_notes(&self, who: &Principal, team_slug: &str) -> Result<Value> {
        let team = self.visible_team(who, team_slug).await?;
        self.require(who, Action::ViewTeam, scope(&team)).await?;
        self.team_view(who, &team).await
    }

    async fn team_view(&self, who: &Principal, team: &Team) -> Result<Value> {
        let decides = self
            .require_quietly(who, Action::ManageNotes, scope(team))
            .await?;
        let client = self.pool.get().await?;
        let mut view = notes::listing(&**client, Kind::Team, team.id).await?;
        view["proposals"] = json!(if decides {
            notes::proposals(&**client, Kind::Team, team.id).await?
        } else {
            Vec::new()
        });
        Ok(view)
    }

    /// Add a team note (team admins and owners).
    /// `check` is the eval gate's for this text (`Threads::team_note_check`).
    pub async fn add_team_note(
        &self,
        who: &Principal,
        team_slug: &str,
        text: &str,
        check: &TeamNoteCheck,
    ) -> Result<Value> {
        let text = notes::check_entry(text)?;
        let team = self.visible_team(who, team_slug).await?;
        self.require(who, Action::ManageNotes, scope(&team)).await?;
        let mut client = self.pool.get().await?;
        let tx = client.transaction().await?;
        let id = notes::add(&*tx, Kind::Team, team.id, &text, who.user_id(), Some(check)).await?;
        self.audit_in(
            &*tx,
            who,
            Action::ManageNotes,
            Outcome::Ok,
            scope(&team),
            json!({"op": "add", "note": id, "chars": text.chars().count(), "eval_run": check.run()}),
        )
        .await?;
        tx.commit().await?;
        self.team_view(who, &team).await
    }

    /// Remove a team note (team admins and owners).
    pub async fn remove_team_note(&self, who: &Principal, team_slug: &str, id: i64) -> Result<()> {
        let team = self.visible_team(who, team_slug).await?;
        self.require(who, Action::ManageNotes, scope(&team)).await?;
        let mut client = self.pool.get().await?;
        let tx = client.transaction().await?;
        notes::remove(&*tx, Kind::Team, team.id, id, who.user_id()).await?;
        self.audit_in(
            &*tx,
            who,
            Action::ManageNotes,
            Outcome::Ok,
            scope(&team),
            json!({"op": "remove", "note": id}),
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }

    /// Accept or decline a proposed team note (team admins and owners). An
    /// acceptance that adds an entry carries the eval gate's check of its
    /// text (`Threads::team_proposal_check`).
    pub async fn decide_team_note(
        &self,
        who: &Principal,
        team_slug: &str,
        id: i64,
        decision: Decision,
        check: Option<&TeamNoteCheck>,
    ) -> Result<Value> {
        let team = self.visible_team(who, team_slug).await?;
        self.require(who, Action::ManageNotes, scope(&team)).await?;
        let op = verb(&decision);
        let mut client = self.pool.get().await?;
        let tx = client.transaction().await?;
        let note = notes::decide(
            &*tx,
            Kind::Team,
            team.id,
            id,
            decision,
            who.user_id(),
            check,
        )
        .await?;
        self.audit_in(
            &*tx,
            who,
            Action::ManageNotes,
            Outcome::Ok,
            scope(&team),
            json!({"op": op, "proposal": id, "note": note}),
        )
        .await?;
        tx.commit().await?;
        self.team_view(who, &team).await
    }

    /// The caller's own notes, with the proposals about them.
    pub async fn my_notes(&self, who: &Principal) -> Result<Value> {
        let user = person(who)?;
        self.my_view(user).await
    }

    async fn my_view(&self, user: Uuid) -> Result<Value> {
        let client = self.pool.get().await?;
        let mut view = notes::listing(&**client, Kind::Person, user).await?;
        view["proposals"] = json!(notes::proposals(&**client, Kind::Person, user).await?);
        Ok(view)
    }

    /// Add one of the caller's own notes.
    pub async fn add_my_note(&self, who: &Principal, text: &str) -> Result<Value> {
        let user = person(who)?;
        let text = notes::check_entry(text)?;
        let mut client = self.pool.get().await?;
        let tx = client.transaction().await?;
        let id = notes::add(&*tx, Kind::Person, user, &text, Some(user), None).await?;
        record(
            &*tx,
            who,
            json!({"op": "add", "note": id, "chars": text.chars().count()}),
        )
        .await?;
        tx.commit().await?;
        self.my_view(user).await
    }

    /// Remove one of the caller's own notes.
    pub async fn remove_my_note(&self, who: &Principal, id: i64) -> Result<()> {
        let user = person(who)?;
        let mut client = self.pool.get().await?;
        let tx = client.transaction().await?;
        notes::remove(&*tx, Kind::Person, user, id, Some(user)).await?;
        record(&*tx, who, json!({"op": "remove", "note": id})).await?;
        tx.commit().await?;
        Ok(())
    }

    /// Accept or decline a proposal about the caller's own notes. Only they
    /// decide it: anyone else is told there is no such proposal.
    pub async fn decide_my_note(
        &self,
        who: &Principal,
        id: i64,
        decision: Decision,
    ) -> Result<Value> {
        let user = person(who)?;
        let op = verb(&decision);
        let mut client = self.pool.get().await?;
        let tx = client.transaction().await?;
        let note = notes::decide(&*tx, Kind::Person, user, id, decision, Some(user), None).await?;
        record(&*tx, who, json!({"op": op, "proposal": id, "note": note})).await?;
        tx.commit().await?;
        self.my_view(user).await
    }
}

/// A person's own notes concern no team: audited under `notes.person`.
async fn record(
    client: &impl tokio_postgres::GenericClient,
    who: &Principal,
    detail: Value,
) -> Result<()> {
    audit::record(
        client,
        Event {
            actor: who,
            action: "notes.person",
            outcome: Outcome::Ok,
            team: None,
            machine: None,
            host: None,
            detail,
        },
    )
    .await
}

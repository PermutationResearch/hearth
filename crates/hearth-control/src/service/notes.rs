//! Curated notes through the API (docs/plans/notes.md, phase 1). Members
//! read their team's notes and a team's admins write them; each person reads
//! and writes their own. The audit records which entry changed and its
//! length, never its text.

use serde_json::{Value, json};
use uuid::Uuid;

use super::{Control, Target};
use crate::audit::{self, Event, Outcome};
use crate::authz::Action;
use crate::hostrpc::HostRpc;
use crate::notes::{self, Kind};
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

impl<R: HostRpc> Control<R> {
    /// The team's notes, for its members.
    pub async fn team_notes(&self, who: &Principal, team_slug: &str) -> Result<Value> {
        let team = self.visible_team(who, team_slug).await?;
        self.require(who, Action::ViewTeam, scope(&team)).await?;
        let client = self.pool.get().await?;
        notes::listing(&**client, Kind::Team, team.id).await
    }

    /// Add a team note (team admins and owners).
    pub async fn add_team_note(
        &self,
        who: &Principal,
        team_slug: &str,
        text: &str,
    ) -> Result<Value> {
        let text = notes::check_entry(text)?;
        let team = self.visible_team(who, team_slug).await?;
        self.require(who, Action::ManageNotes, scope(&team)).await?;
        let mut client = self.pool.get().await?;
        let tx = client.transaction().await?;
        let id = notes::add(&*tx, Kind::Team, team.id, &text, who.user_id()).await?;
        self.audit_in(
            &*tx,
            who,
            Action::ManageNotes,
            Outcome::Ok,
            scope(&team),
            json!({"op": "add", "note": id, "chars": text.chars().count()}),
        )
        .await?;
        tx.commit().await?;
        let client = self.pool.get().await?;
        notes::listing(&**client, Kind::Team, team.id).await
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

    /// The caller's own notes.
    pub async fn my_notes(&self, who: &Principal) -> Result<Value> {
        let user = person(who)?;
        let client = self.pool.get().await?;
        notes::listing(&**client, Kind::Person, user).await
    }

    /// Add one of the caller's own notes.
    pub async fn add_my_note(&self, who: &Principal, text: &str) -> Result<Value> {
        let user = person(who)?;
        let text = notes::check_entry(text)?;
        let mut client = self.pool.get().await?;
        let tx = client.transaction().await?;
        let id = notes::add(&*tx, Kind::Person, user, &text, Some(user)).await?;
        record(
            &*tx,
            who,
            json!({"op": "add", "note": id, "chars": text.chars().count()}),
        )
        .await?;
        tx.commit().await?;
        let client = self.pool.get().await?;
        notes::listing(&**client, Kind::Person, user).await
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

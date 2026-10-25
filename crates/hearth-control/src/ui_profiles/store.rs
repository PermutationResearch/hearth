use deadpool_postgres::Pool;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

use super::UiProfile;
use crate::audit::{self, Event, Outcome};
use crate::db::GenericClient;
use crate::principal::Principal;
use crate::{Error, Result};

/// One immutable, personally owned presentation revision.
#[derive(Clone, Debug, Serialize)]
pub struct Revision {
    pub revision: Uuid,
    pub profile: UiProfile,
}

/// An exact saved revision or a named bundled profile.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Preference {
    pub profile_id: String,
    pub revision: Option<Uuid>,
}

fn person(who: &Principal) -> Result<Uuid> {
    who.user_id()
        .ok_or_else(|| Error::Denied("UI profiles belong to a signed-in person".into()))
}

fn event<'a>(who: &'a Principal, action: &'a str, detail: Value) -> Event<'a> {
    Event {
        actor: who,
        action,
        outcome: Outcome::Ok,
        team: None,
        machine: None,
        host: None,
        detail,
    }
}

/// List only the caller's saved presentation revisions.
pub async fn list(pool: &Pool, who: &Principal) -> Result<Vec<Revision>> {
    let person = person(who)?;
    let client = pool.get().await?;
    let rows = client.query(
        "SELECT revision, profile FROM ui_profile_revisions WHERE person_id=$1 ORDER BY created_at DESC, revision",
        &[&person],
    ).await?;
    rows.into_iter()
        .map(|row| {
            Ok(Revision {
                revision: row.get(0),
                profile: UiProfile::try_from(row.get::<_, Value>(1))
                    .map_err(|error| Error::Internal(format!("stored UI profile: {error}")))?,
            })
        })
        .collect()
}

/// Save another immutable revision, without changing the current selection.
pub async fn create(pool: &Pool, who: &Principal, profile: UiProfile) -> Result<Revision> {
    let person = person(who)?;
    let revision = Uuid::new_v4();
    let body = serde_json::to_value(&profile)?;
    let mut client = pool.get().await?;
    let tx = client.transaction().await?;
    tx.execute(
        "INSERT INTO ui_profile_revisions(revision, person_id, profile_id, profile) VALUES($1,$2,$3,$4)",
        &[&revision, &person, &profile.id(), &body],
    ).await?;
    audit::record(
        &tx,
        event(
            who,
            "ui_profile.create",
            json!({"revision":revision, "profile_id":profile.id()}),
        ),
    )
    .await?;
    tx.commit().await?;
    Ok(Revision { revision, profile })
}

/// Read the caller's selection, defaulting to the bundled Hearth interface.
pub async fn preference(pool: &Pool, who: &Principal) -> Result<Preference> {
    let person = person(who)?;
    let client = pool.get().await?;
    let row = client
        .query_opt(
            "SELECT profile_id, revision FROM ui_preferences WHERE person_id=$1",
            &[&person],
        )
        .await?;
    Ok(row.map_or(
        Preference {
            profile_id: "hearth".into(),
            revision: None,
        },
        |row| Preference {
            profile_id: row.get(0),
            revision: row.get(1),
        },
    ))
}

/// Select a bundled interface or an exact revision owned by this person.
pub async fn select(pool: &Pool, who: &Principal, preference: Preference) -> Result<Preference> {
    let person = person(who)?;
    let mut client = pool.get().await?;
    let tx = client.transaction().await?;
    if let Some(revision) = preference.revision {
        let owned = tx.query_opt(
            "SELECT revision FROM ui_profile_revisions WHERE person_id=$1 AND profile_id=$2 AND revision=$3",
            &[&person, &preference.profile_id, &revision],
        ).await?;
        if owned.is_none() {
            return Err(Error::Denied(
                "UI revision does not belong to this person and profile".into(),
            ));
        }
    } else if !["hearth", "chatgpt-style", "claude-style", "workbench"]
        .contains(&preference.profile_id.as_str())
    {
        return Err(Error::Invalid(
            "custom UI profiles need an exact saved revision".into(),
        ));
    }
    tx.execute(
        "INSERT INTO ui_preferences(person_id,profile_id,revision) VALUES($1,$2,$3)
         ON CONFLICT(person_id) DO UPDATE SET profile_id=EXCLUDED.profile_id,revision=EXCLUDED.revision",
        &[&person, &preference.profile_id, &preference.revision],
    ).await?;
    audit::record(
        &tx,
        event(
            who,
            "ui_profile.select",
            json!({"revision":preference.revision,"profile_id":preference.profile_id}),
        ),
    )
    .await?;
    tx.commit().await?;
    Ok(preference)
}

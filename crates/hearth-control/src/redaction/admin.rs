//! Slice 5: what the admin API serves (`/api/v1/redaction`, http.rs). Only
//! an instance admin or the local admin may read or change any of it: a
//! run rewrites history across every team.

use serde::Serialize;
use uuid::Uuid;

use super::profiles;
use super::rules::{RuleSet, Source, default_profile};
use super::runs::{self, Run};
use crate::db::GenericClient;
use crate::principal::Principal;
use crate::{Error, Result};

/// A rule a profile may name.
#[derive(Clone, Debug, Serialize)]
pub struct RuleView {
    pub id: String,
    pub source: Source,
    pub description: String,
    /// Why it cannot apply to stored text; such a rule is never enabled.
    pub unsupported: Option<String>,
    /// Named by the default profile.
    pub default: bool,
}

/// A profile as listed.
#[derive(Clone, Debug, Serialize)]
pub struct ProfileView {
    pub id: Uuid,
    pub name: String,
    pub status: String,
    pub revision: String,
    pub rules: Vec<String>,
    pub created_at_unix: i64,
    pub published_at_unix: Option<i64>,
    pub retired_at_unix: Option<i64>,
}

/// Everything the Redaction page lists.
#[derive(Clone, Debug, Serialize)]
pub struct Overview {
    /// The rule set new profiles are made from.
    pub revision: String,
    pub rules: Vec<RuleView>,
    pub profiles: Vec<ProfileView>,
    pub runs: Vec<Run>,
}

const PROFILE_COLUMNS: &str = "id, name, status, revision, rule_ids,
     extract(epoch FROM created_at)::bigint, extract(epoch FROM published_at)::bigint,
     extract(epoch FROM retired_at)::bigint";

fn profile(row: &tokio_postgres::Row) -> ProfileView {
    ProfileView {
        id: row.get(0),
        name: row.get(1),
        status: row.get(2),
        revision: row.get(3),
        rules: row.get(4),
        created_at_unix: row.get(5),
        published_at_unix: row.get(6),
        retired_at_unix: row.get(7),
    }
}

async fn one(client: &impl GenericClient, id: Uuid) -> Result<ProfileView> {
    client
        .query_opt(
            &format!("SELECT {PROFILE_COLUMNS} FROM redaction_profiles WHERE id = $1"),
            &[&id],
        )
        .await?
        .map(|row| profile(&row))
        .ok_or_else(|| Error::NotFound(format!("no redaction profile {id}")))
}

/// The rules, the profiles and the runs.
pub async fn overview(client: &impl GenericClient, who: &Principal) -> Result<Overview> {
    profiles::may_manage(who)?;
    let set = RuleSet::embedded()?;
    let (_, default) = default_profile()?;
    let rules = set
        .rules
        .iter()
        .map(|rule| RuleView {
            id: rule.id.clone(),
            source: rule.source,
            description: rule.description.clone(),
            unsupported: rule.unsupported.clone(),
            default: default.contains(&rule.id),
        })
        .collect();
    let profiles = client
        .query(
            &format!(
                "SELECT {PROFILE_COLUMNS} FROM redaction_profiles ORDER BY created_at DESC, id"
            ),
            &[],
        )
        .await?
        .iter()
        .map(profile)
        .collect();
    Ok(Overview {
        revision: set.revision,
        rules,
        profiles,
        runs: runs::list(client, who).await?,
    })
}

/// Create a draft profile: the default one, or `name` with `rules`.
pub async fn create(
    client: &mut deadpool_postgres::ClientWrapper,
    who: &Principal,
    name: Option<&str>,
    rules: Option<&[String]>,
) -> Result<ProfileView> {
    let created = match (name, rules) {
        (None, None) => profiles::create_default(client, who).await?,
        (Some(name), Some(rules)) => profiles::create(client, who, name, rules).await?,
        _ => {
            return Err(Error::Invalid(
                "a profile has both a name and its rules, or neither (the default)".into(),
            ));
        }
    };
    one(client, created.id).await
}

/// Publish a draft, which queues its run; in one transaction.
pub async fn publish(
    client: &mut deadpool_postgres::ClientWrapper,
    who: &Principal,
    id: Uuid,
) -> Result<ProfileView> {
    let tx = client.transaction().await?;
    profiles::publish_in(&tx, who, id).await?;
    let published = one(&tx, id).await?;
    tx.commit().await?;
    Ok(published)
}

/// Retire a published profile: its run stops at its next write.
pub async fn retire(
    client: &mut deadpool_postgres::ClientWrapper,
    who: &Principal,
    id: Uuid,
) -> Result<ProfileView> {
    profiles::retire(client, who, id).await?;
    one(client, id).await
}

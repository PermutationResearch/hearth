//! Redaction profiles (historical redaction, slice 2): which rules of a rule
//! set a run applies, named one by one. A profile is immutable once created
//! and moves only from draft to published to retired (migration 36). Its
//! digest covers the rule set's revision, its global allowlist and every
//! enabled rule as stored; loading a profile recomputes the digest from the
//! stored rows and refuses one that no longer matches.
//!
//! Only an instance admin or the local admin may create, publish or retire a
//! profile: a run rewrites history across every team.

use std::collections::BTreeSet;

use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use super::rules::{Allowlist, Matcher, Rule, RuleSet};
use crate::audit::{self, Event, Outcome};
use crate::db::GenericClient;
use crate::principal::Principal;
use crate::{Error, Result};

/// A stored profile.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Profile {
    pub id: Uuid,
    pub name: String,
    pub revision: String,
    pub rules: Vec<String>,
    pub compiled_sha256: [u8; 32],
    pub status: String,
}

pub(crate) fn may_manage(who: &Principal) -> Result<()> {
    match who {
        Principal::LocalAdmin
        | Principal::User {
            instance_admin: true,
            ..
        } => Ok(()),
        _ => Err(Error::Denied(
            "only an instance admin may manage redaction profiles".into(),
        )),
    }
}

/// The rules of `revision` named in `ids` (sorted, as stored), and the rule
/// set's global allowlist.
async fn stored_rules(
    client: &impl GenericClient,
    revision: &str,
    ids: &[String],
) -> Result<(Vec<Value>, Value)> {
    let global: Value = client
        .query_opt(
            "SELECT global_allowlist FROM redaction_rule_sets WHERE revision = $1",
            &[&revision],
        )
        .await?
        .ok_or_else(|| Error::NotFound(format!("rule set {revision} is not installed")))?
        .get(0);
    let rows = client
        .query(
            "SELECT rule_id, spec, unsupported FROM redaction_rules
              WHERE revision = $1 AND rule_id = ANY($2) ORDER BY rule_id",
            &[&revision, &ids],
        )
        .await?;
    let found: BTreeSet<String> = rows.iter().map(|r| r.get::<_, String>(0)).collect();
    let unknown: Vec<&String> = ids.iter().filter(|id| !found.contains(*id)).collect();
    if !unknown.is_empty() {
        return Err(Error::Invalid(format!(
            "rule set {revision} has no rule {unknown:?}"
        )));
    }
    let unsupported: Vec<String> = rows
        .iter()
        .filter_map(|r| {
            r.get::<_, Option<String>>(2)
                .map(|why| format!("{} ({why})", r.get::<_, String>(0)))
        })
        .collect();
    if !unsupported.is_empty() {
        return Err(Error::Invalid(format!(
            "rules that cannot apply to stored text: {}",
            unsupported.join("; ")
        )));
    }
    Ok((rows.iter().map(|r| r.get(1)).collect(), global))
}

/// The digest a profile names: its rule set, the global allowlist and each
/// enabled rule, as stored.
fn digest(revision: &str, global: &Value, specs: &[Value]) -> [u8; 32] {
    let canonical = json!({"revision": revision, "global": global, "rules": specs});
    Sha256::digest(canonical.to_string().as_bytes()).into()
}

fn profile(row: &tokio_postgres::Row) -> Result<Profile> {
    Ok(Profile {
        id: row.get(0),
        name: row.get(1),
        revision: row.get(2),
        rules: row.get(3),
        compiled_sha256: <[u8; 32]>::try_from(row.get::<_, Vec<u8>>(4).as_slice())
            .map_err(|_| Error::Internal("profile digest is malformed".into()))?,
        status: row.get(5),
    })
}

const COLUMNS: &str = "id, name, revision, rule_ids, compiled_sha256, status";

async fn record(
    client: &impl GenericClient,
    who: &Principal,
    action: &'static str,
    detail: Value,
) -> Result<()> {
    audit::record(
        client,
        Event {
            actor: who,
            action,
            outcome: Outcome::Ok,
            team: None,
            machine: None,
            host: None,
            detail,
        },
    )
    .await
}

/// Create a draft profile of the installed rule set built into this binary,
/// enabling exactly `rules`. Its audit commits in the same transaction.
pub async fn create(
    client: &mut deadpool_postgres::ClientWrapper,
    who: &Principal,
    name: &str,
    rules: &[String],
) -> Result<Profile> {
    may_manage(who)?;
    let name = name.trim();
    if name.is_empty() || name.chars().count() > 100 {
        return Err(Error::Invalid(
            "a profile name has 1 to 100 characters".into(),
        ));
    }
    let mut ids: Vec<String> = rules.to_vec();
    ids.sort();
    if ids.is_empty() {
        return Err(Error::Invalid("a profile enables at least one rule".into()));
    }
    if ids.windows(2).any(|pair| pair[0] == pair[1]) {
        return Err(Error::Invalid("a profile names each rule once".into()));
    }
    let revision = RuleSet::embedded()?.revision;
    let tx = client.transaction().await?;
    let (specs, global) = stored_rules(&tx, &revision, &ids).await?;
    let compiled = digest(&revision, &global, &specs);
    let row = tx
        .query_one(
            &format!(
                "INSERT INTO redaction_profiles (name, revision, rule_ids, compiled_sha256, created_by)
                 VALUES ($1, $2, $3, $4, $5) RETURNING {COLUMNS}"
            ),
            &[&name, &revision, &ids, &compiled.as_slice(), &who.user_id()],
        )
        .await?;
    let created = profile(&row)?;
    record(
        &tx,
        who,
        "redaction.profile.created",
        json!({
            "profile": created.id, "name": created.name, "revision": revision,
            "rules": created.rules.len(), "compiled": crate::integrity::hex(&compiled),
        }),
    )
    .await?;
    tx.commit().await?;
    Ok(created)
}

/// Create a draft of the default profile (`redaction-rules/default-profile.toml`).
pub async fn create_default(
    client: &mut deadpool_postgres::ClientWrapper,
    who: &Principal,
) -> Result<Profile> {
    let (name, rules) = super::rules::default_profile()?;
    create(client, who, &name, &rules).await
}

async fn advance(
    client: &deadpool_postgres::Transaction<'_>,
    who: &Principal,
    id: Uuid,
    from: &str,
    to: &str,
    action: &'static str,
) -> Result<Profile> {
    may_manage(who)?;
    let stamp = if to == "published" {
        "published_at"
    } else {
        "retired_at"
    };
    let row = client
        .query_opt(
            &format!(
                "UPDATE redaction_profiles SET status = $3, {stamp} = clock_timestamp()
                  WHERE id = $1 AND status = $2 RETURNING {COLUMNS}"
            ),
            &[&id, &from, &to],
        )
        .await?
        .ok_or_else(|| Error::Conflict(format!("profile {id} is not {from}")))?;
    let changed = profile(&row)?;
    record(
        client,
        who,
        action,
        json!({"profile": id, "name": changed.name}),
    )
    .await?;
    Ok(changed)
}

/// Publish a draft: from now on runs may apply it, and it never changes.
/// Publishing, its run request and their audits commit together.
pub async fn publish(
    client: &mut deadpool_postgres::ClientWrapper,
    who: &Principal,
    id: Uuid,
) -> Result<Profile> {
    let tx = client.transaction().await?;
    let published = publish_in(&tx, who, id).await?;
    tx.commit().await?;
    Ok(published)
}

pub(super) async fn publish_in(
    tx: &deadpool_postgres::Transaction<'_>,
    who: &Principal,
    id: Uuid,
) -> Result<Profile> {
    let published = advance(
        tx,
        who,
        id,
        "draft",
        "published",
        "redaction.profile.published",
    )
    .await?;
    super::runs::enqueue(tx, who, id).await?;
    Ok(published)
}

/// Retire a published profile: no new run applies it.
pub async fn retire(
    client: &mut deadpool_postgres::ClientWrapper,
    who: &Principal,
    id: Uuid,
) -> Result<Profile> {
    let tx = client.transaction().await?;
    let retired = advance(
        &tx,
        who,
        id,
        "published",
        "retired",
        "redaction.profile.retired",
    )
    .await?;
    tx.commit().await?;
    Ok(retired)
}

/// A profile and its rules ready to match text. Refuses a profile whose
/// stored rules no longer hash to its digest.
pub async fn load(client: &impl GenericClient, id: Uuid) -> Result<(Profile, Matcher)> {
    let row = client
        .query_opt(
            &format!("SELECT {COLUMNS} FROM redaction_profiles WHERE id = $1"),
            &[&id],
        )
        .await?
        .ok_or_else(|| Error::NotFound(format!("no redaction profile {id}")))?;
    let profile = profile(&row)?;
    let (specs, global) = stored_rules(client, &profile.revision, &profile.rules).await?;
    if digest(&profile.revision, &global, &specs) != profile.compiled_sha256 {
        return Err(Error::Conflict(format!(
            "profile {id} no longer matches the rules it was created from"
        )));
    }
    let rules: Vec<Rule> = specs
        .into_iter()
        .map(serde_json::from_value)
        .collect::<std::result::Result<_, _>>()
        .map_err(|e| Error::Internal(format!("stored rule: {e}")))?;
    let global: Vec<Allowlist> = serde_json::from_value(global)
        .map_err(|e| Error::Internal(format!("stored allowlist: {e}")))?;
    let matcher = Matcher::new(&rules, &global)?;
    Ok((profile, matcher))
}

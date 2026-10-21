//! Private image templates (docs/plans/nix-grpc-builds.md, section 4).
//!
//! A host materializes a staged build into an image that only a request
//! naming its artifact may use (hearth-host `image materialize`). An instance
//! admin gives such an image to one team as a template, from the host's
//! receipt, and records each further host that holds the same build. The
//! team's members list its templates and create machines from them by the
//! template's name. Nobody else sees them, and their images on the hosts are
//! never listed, placed or accepted by name: images chosen by name are the
//! public base images an operator imported from paths.

use serde_json::{Value, json};
use tokio_postgres::GenericClient;
use uuid::Uuid;

use super::{Control, Target, conflict_as, validate_label};
use crate::audit::Outcome;
use crate::authz::Action;
use crate::hostrpc::HostRpc;
use crate::principal::Principal;
use crate::registry::{self, Host, Team};
use crate::{Error, Result};

/// Where a template is ready: a host, its artifact for the build there, and
/// the image's name on that host.
#[derive(Clone, Debug)]
pub(crate) struct TemplateHost {
    pub host_id: Uuid,
    pub artifact: String,
    pub host_image: String,
}

/// What a host's receipt says about a build, checked to be the artifact
/// asked for.
struct Receipt {
    raw: Value,
    manifest_sha256: String,
    host_image: String,
    os: String,
    size_gib: i32,
    system: String,
    provenance: Value,
}

impl<R: HostRpc> Control<R> {
    /// Give `team` the image a host materialized from `artifact`, as template
    /// `name` (instance admins).
    pub async fn create_template(
        &self,
        who: &Principal,
        team_slug: &str,
        name: &str,
        host_name: &str,
        artifact: &str,
    ) -> Result<Value> {
        validate_label("template", name)?;
        validate_artifact(artifact)?;
        let (team, host) = self.template_scope(who, team_slug, host_name).await?;
        let receipt = self.receipt_from(&host, artifact).await?;
        let id = Uuid::new_v4();
        let mut client = self.pool.get().await?;
        let tx = client.transaction().await?;
        tx.execute(
            "INSERT INTO image_templates
                    (id, team_id, name, manifest_sha256, os, size_gib, system, provenance, created_by)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)",
            &[
                &id,
                &team.id,
                &name,
                &receipt.manifest_sha256,
                &receipt.os,
                &receipt.size_gib,
                &receipt.system,
                &receipt.provenance,
                &who.user_id(),
            ],
        )
        .await
        .map_err(|e| {
            conflict_as(
                Error::from(e),
                format!("team {team_slug} already has a template named {name}"),
            )
        })?;
        record_host(&*tx, id, &host, artifact, &receipt).await?;
        self.audit_in(
            &*tx,
            who,
            Action::ManageTemplates,
            Outcome::Ok,
            Target {
                team: Some(team.id),
                host: Some(host.id),
                ..Target::default()
            },
            json!({"template": name, "host": host.name, "artifact": artifact,
                   "manifest_sha256": receipt.manifest_sha256}),
        )
        .await?;
        tx.commit().await?;
        let client = self.pool.get().await?;
        template_json(&**client, &team, name).await
    }

    /// Record another host holding template `name`'s build (instance admins).
    /// The host's artifact must be the same build: the same manifest digest.
    pub async fn add_template_host(
        &self,
        who: &Principal,
        team_slug: &str,
        name: &str,
        host_name: &str,
        artifact: &str,
    ) -> Result<Value> {
        validate_artifact(artifact)?;
        let (team, host) = self.template_scope(who, team_slug, host_name).await?;
        let receipt = self.receipt_from(&host, artifact).await?;
        let mut client = self.pool.get().await?;
        let tx = client.transaction().await?;
        let row = tx
            .query_opt(
                "SELECT id, manifest_sha256 FROM image_templates WHERE team_id = $1 AND name = $2
                    FOR UPDATE",
                &[&team.id, &name],
            )
            .await?
            .ok_or_else(|| Error::NotFound(format!("no template {name} in team {team_slug}")))?;
        let (id, manifest): (Uuid, String) = (row.get(0), row.get(1));
        if receipt.manifest_sha256 != manifest {
            return Err(Error::Conflict(format!(
                "artifact {artifact} on host {} is another build (manifest {}), not template {name}'s ({manifest})",
                host.name, receipt.manifest_sha256
            )));
        }
        record_host(&*tx, id, &host, artifact, &receipt).await?;
        self.audit_in(
            &*tx,
            who,
            Action::ManageTemplates,
            Outcome::Ok,
            Target {
                team: Some(team.id),
                host: Some(host.id),
                ..Target::default()
            },
            json!({"template": name, "host": host.name, "artifact": artifact}),
        )
        .await?;
        tx.commit().await?;
        let client = self.pool.get().await?;
        template_json(&**client, &team, name).await
    }

    /// The team's templates and the hosts each is ready on (its members).
    pub async fn list_templates(&self, who: &Principal, team_slug: &str) -> Result<Vec<Value>> {
        let team = self.visible_team(who, team_slug).await?;
        self.require(
            who,
            Action::ViewTeam,
            Target {
                team: Some(team.id),
                ..Target::default()
            },
        )
        .await?;
        let client = self.pool.get().await?;
        let names: Vec<String> = client
            .query(
                "SELECT name FROM image_templates WHERE team_id = $1 ORDER BY name",
                &[&team.id],
            )
            .await?
            .iter()
            .map(|r| r.get(0))
            .collect();
        let mut templates = Vec::new();
        for name in names {
            templates.push(template_json(&**client, &team, &name).await?);
        }
        Ok(templates)
    }

    /// Where `team`'s template `name` is ready, for a machine create in that
    /// team. Another team's template of that name is not this team's.
    pub(super) async fn template_hosts(
        &self,
        team: &Team,
        name: &str,
    ) -> Result<Vec<TemplateHost>> {
        let client = self.pool.get().await?;
        let hosts: Vec<TemplateHost> = client
            .query(
                "SELECT th.host_id, th.artifact, th.host_image
                   FROM template_hosts th JOIN image_templates t ON t.id = th.template_id
                  WHERE t.team_id = $1 AND t.name = $2
                  ORDER BY th.host_id",
                &[&team.id, &name],
            )
            .await?
            .iter()
            .map(|r| TemplateHost {
                host_id: r.get(0),
                artifact: r.get(1),
                host_image: r.get(2),
            })
            .collect();
        if hosts.is_empty() {
            return Err(Error::NotFound(format!(
                "no template {name} in team {}",
                team.slug
            )));
        }
        Ok(hosts)
    }

    /// Authorize a template change and find its team and host.
    async fn template_scope(
        &self,
        who: &Principal,
        team_slug: &str,
        host_name: &str,
    ) -> Result<(Team, Host)> {
        self.require(who, Action::ManageTemplates, Target::default())
            .await?;
        let client = self.pool.get().await?;
        let team = registry::team_by_slug(&**client, team_slug)
            .await?
            .ok_or_else(|| Error::NotFound(format!("no team {team_slug}")))?;
        let host = registry::host_by_name(&**client, host_name)
            .await?
            .ok_or_else(|| Error::NotFound(format!("no host {host_name}")))?;
        Ok((team, host))
    }

    /// The host's receipt for `artifact`, which must be about that artifact.
    async fn receipt_from(&self, host: &Host, artifact: &str) -> Result<Receipt> {
        let raw = self
            .rpc
            .call(host, &json!({"op": "receipt", "artifact": artifact}))
            .await?;
        let text = |v: &Value| v.as_str().map(str::to_string);
        let parsed = (|| {
            if raw["artifact"] != artifact || raw["image"]["artifact"] != artifact {
                return None;
            }
            Some(Receipt {
                manifest_sha256: text(&raw["manifest_sha256"])?,
                host_image: text(&raw["image"]["name"])?,
                os: text(&raw["image"]["os"])?,
                size_gib: i32::try_from(raw["image"]["size_gib"].as_u64()?).ok()?,
                system: text(&raw["system"])?,
                provenance: raw.get("provenance")?.clone(),
                raw: raw.clone(),
            })
        })();
        parsed.ok_or_else(|| {
            Error::Host(format!(
                "host {} answered no receipt for artifact {artifact}",
                host.name
            ))
        })
    }
}

/// Record that `host` holds template `id`'s build as `artifact`.
async fn record_host(
    tx: &impl GenericClient,
    id: Uuid,
    host: &Host,
    artifact: &str,
    receipt: &Receipt,
) -> Result<()> {
    tx.execute(
        "INSERT INTO template_hosts (host_id, artifact, template_id, host_image, receipt)
         VALUES ($1, $2, $3, $4, $5)",
        &[&host.id, &artifact, &id, &receipt.host_image, &receipt.raw],
    )
    .await
    .map_err(|e| {
        conflict_as(
            Error::from(e),
            format!(
                "host {} already holds a template from artifact {artifact}, or this template",
                host.name
            ),
        )
    })?;
    Ok(())
}

async fn template_json(client: &impl GenericClient, team: &Team, name: &str) -> Result<Value> {
    let row = client
        .query_one(
            "SELECT id, os, size_gib, system, manifest_sha256, provenance, created_at::text
               FROM image_templates WHERE team_id = $1 AND name = $2",
            &[&team.id, &name],
        )
        .await?;
    let id: Uuid = row.get(0);
    let hosts: Vec<Value> = client
        .query(
            "SELECT h.name, th.host_image, th.recorded_at::text
               FROM template_hosts th JOIN hosts h ON h.id = th.host_id
              WHERE th.template_id = $1 ORDER BY h.name",
            &[&id],
        )
        .await?
        .iter()
        .map(|r| {
            json!({"host": r.get::<_, String>(0), "image": r.get::<_, String>(1),
                   "recorded_at": r.get::<_, String>(2)})
        })
        .collect();
    Ok(json!({
        "id": id, "team": team.slug, "name": name,
        "os": row.get::<_, String>(1), "size_gib": row.get::<_, i32>(2),
        "system": row.get::<_, String>(3), "manifest_sha256": row.get::<_, String>(4),
        "provenance": row.get::<_, Value>(5), "created_at": row.get::<_, String>(6),
        "hosts": hosts,
    }))
}

fn validate_artifact(artifact: &str) -> Result<()> {
    if artifact.len() != 32
        || !artifact
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        return Err(Error::Invalid(format!(
            "invalid artifact {artifact:?}: expected 32 lowercase hex digits"
        )));
    }
    Ok(())
}

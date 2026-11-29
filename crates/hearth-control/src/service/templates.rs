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

use std::collections::HashSet;

use serde_json::{Value, json};
use uuid::Uuid;

use super::{Control, Target, conflict_as, validate_label};
use crate::audit::Outcome;
use crate::authz::Action;
use crate::db::GenericClient;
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
        record_host(&tx, id, &host, artifact, &receipt).await?;
        self.audit_in(
            &tx,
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
        template_json(&*client, &team, name).await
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
        let id = template_id(&tx, &team, name).await?;
        let manifest: String = tx
            .query_one(
                "SELECT manifest_sha256 FROM image_templates WHERE id = $1",
                &[&id],
            )
            .await?
            .get(0);
        if receipt.manifest_sha256 != manifest {
            return Err(Error::Conflict(format!(
                "artifact {artifact} on host {} is another build (manifest {}), not template {name}'s ({manifest})",
                host.name, receipt.manifest_sha256
            )));
        }
        record_host(&tx, id, &host, artifact, &receipt).await?;
        self.audit_in(
            &tx,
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
        template_json(&*client, &team, name).await
    }

    /// The team's templates and the hosts each is ready on (its members).
    pub async fn list_templates(&self, who: &Principal, team_slug: &str) -> Result<Vec<Value>> {
        use futures_util::{StreamExt, TryStreamExt, stream};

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
        stream::iter(names.into_iter().map(|name| {
            let client = &*client;
            let team = &team;
            async move { template_json(client, team, &name).await }
        }))
        .buffered(4)
        .try_collect()
        .await
    }

    /// Where `team`'s template `name` is ready, for a machine create in that
    /// team. Another team's template of that name is not this team's.
    pub(super) async fn template_hosts(
        &self,
        team: &Team,
        name: &str,
    ) -> Result<Vec<TemplateHost>> {
        let client = self.pool.get().await?;
        let template: Uuid = client
            .query_opt(
                "SELECT id FROM image_templates WHERE team_id = $1 AND name = $2",
                &[&team.id, &name],
            )
            .await?
            .ok_or_else(|| Error::NotFound(format!("no template {name} in team {}", team.slug)))?
            .get(0);
        let hosts: Vec<TemplateHost> = client
            .query(
                "SELECT host_id, artifact, host_image FROM template_hosts
                  WHERE template_id = $1 ORDER BY host_id",
                &[&template],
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
            return Err(Error::Conflict(format!(
                "template {name} is not ready on any host: no host holds its build now"
            )));
        }
        Ok(hosts)
    }

    /// Retire template `name` (instance admins): no machine is created from
    /// it again. Machines made from it keep their disks, and the hosts keep
    /// the image, which stays private.
    pub async fn retire_template(
        &self,
        who: &Principal,
        team_slug: &str,
        name: &str,
    ) -> Result<()> {
        // Retiring is an instance admin's, as giving is.
        self.require(who, Action::ManageTemplates, Target::default())
            .await?;
        let mut client = self.pool.get().await?;
        let team = registry::team_by_slug(&*client, team_slug)
            .await?
            .ok_or_else(|| Error::NotFound(format!("no team {team_slug}")))?;
        let tx = client.transaction().await?;
        let id = template_id(&tx, &team, name).await?;
        tx.execute("DELETE FROM template_hosts WHERE template_id = $1", &[&id])
            .await?;
        tx.execute("DELETE FROM image_templates WHERE id = $1", &[&id])
            .await?;
        self.audit_in(
            &tx,
            who,
            Action::ManageTemplates,
            Outcome::Ok,
            Target {
                team: Some(team.id),
                ..Target::default()
            },
            json!({"template": name, "retired": true}),
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }

    /// Stop placing template `name` on `host` (instance admins). The host
    /// keeps the image.
    pub async fn drop_template_host(
        &self,
        who: &Principal,
        team_slug: &str,
        name: &str,
        host_name: &str,
    ) -> Result<Value> {
        let (team, host) = self.template_scope(who, team_slug, host_name).await?;
        let mut client = self.pool.get().await?;
        let tx = client.transaction().await?;
        let id = template_id(&tx, &team, name).await?;
        let dropped = tx
            .execute(
                "DELETE FROM template_hosts WHERE template_id = $1 AND host_id = $2",
                &[&id, &host.id],
            )
            .await?;
        if dropped == 0 {
            return Err(Error::NotFound(format!(
                "template {name} is not on host {}",
                host.name
            )));
        }
        self.audit_in(
            &tx,
            who,
            Action::ManageTemplates,
            Outcome::Ok,
            Target {
                team: Some(team.id),
                host: Some(host.id),
                ..Target::default()
            },
            json!({"template": name, "host": host.name, "dropped": "by an instance admin"}),
        )
        .await?;
        tx.commit().await?;
        let client = self.pool.get().await?;
        template_json(&*client, &team, name).await
    }

    /// After a host check: drop the receipts of templates whose image the
    /// host no longer holds (by name and artifact), as `who`, who checked.
    /// The host's answer is the truth; a template it held nowhere else is
    /// then ready nowhere. Returns what was dropped.
    pub(super) async fn drop_gone_receipts(
        &self,
        who: &Principal,
        host: &Host,
        images: &Value,
    ) -> Result<Vec<Value>> {
        let held: HashSet<(&str, &str)> = images
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|i| Some((i["name"].as_str()?, i["artifact"].as_str()?)))
            .collect();
        let mut client = self.pool.get().await?;
        let tx = client.transaction().await?;
        let rows = tx
            .query(
                "SELECT th.artifact, th.host_image, t.name, t.team_id, tm.slug
                   FROM template_hosts th
                   JOIN image_templates t ON t.id = th.template_id
                   JOIN teams tm ON tm.id = t.team_id
                  WHERE th.host_id = $1
                  ORDER BY tm.slug, t.name
                    FOR UPDATE OF th",
                &[&host.id],
            )
            .await?;
        let mut dropped = Vec::new();
        for row in rows {
            let (artifact, image, name, team, slug): (String, String, String, Uuid, String) =
                (row.get(0), row.get(1), row.get(2), row.get(3), row.get(4));
            if held.contains(&(image.as_str(), artifact.as_str())) {
                continue;
            }
            tx.execute(
                "DELETE FROM template_hosts WHERE host_id = $1 AND artifact = $2",
                &[&host.id, &artifact],
            )
            .await?;
            let detail = json!({"template": name, "team": slug, "host": host.name,
                                "artifact": artifact,
                                "dropped": "the host no longer holds the image"});
            self.audit_in(
                &tx,
                who,
                Action::ManageTemplates,
                Outcome::Ok,
                Target {
                    team: Some(team),
                    host: Some(host.id),
                    ..Target::default()
                },
                detail.clone(),
            )
            .await?;
            dropped.push(detail);
        }
        tx.commit().await?;
        Ok(dropped)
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
        let team = registry::team_by_slug(&*client, team_slug)
            .await?
            .ok_or_else(|| Error::NotFound(format!("no team {team_slug}")))?;
        let host = registry::host_by_name(&*client, host_name)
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

/// Template `name` of `team`, locked for a change.
async fn template_id(tx: &impl GenericClient, team: &Team, name: &str) -> Result<Uuid> {
    Ok(tx
        .query_opt(
            "SELECT id FROM image_templates WHERE team_id = $1 AND name = $2 FOR UPDATE",
            &[&team.id, &name],
        )
        .await?
        .ok_or_else(|| Error::NotFound(format!("no template {name} in team {}", team.slug)))?
        .get(0))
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

//! Fleet and standalone Heartboxes share native authorization and host control.
use super::{Control, NewMachine, Target, host_machine_name};
use crate::db::GenericClient;
use crate::fleet::heartbox::{HeartboxCreate, Ownership, require_current};
use crate::hostrpc::HostRpc;
use crate::principal::Principal;
use crate::registry::{self, Host, Machine};
use crate::{Error, Result};
use serde_json::{Value, json};
use uuid::Uuid;

pub(crate) fn heartbox_name(id: Uuid) -> String {
    format!("hb-{}", id.simple())
}

impl<R: HostRpc> Control<R> {
    /// A fixed native identity is admitted in PostgreSQL before remote creation.
    pub(crate) async fn create_heartbox(&self, request: HeartboxCreate) -> Result<Machine> {
        request.config.validate()?;
        let standalone = crate::heartbox::HeartboxStore::new(self.pool.clone());
        if let Some(session) = standalone.session_binding(request.id).await? {
            self.heartbox_binding(request.user, &request.team, request.id)
                .await?;
            standalone
                .require_current(session.id, session.epoch)
                .await?;
            if session.state != "initializing"
                || session.active_command != Some(session.id)
                || serde_json::to_value(session.native())? != serde_json::to_value(&request.config)?
            {
                return Err(Error::Conflict("standalone Heartbox creation requires its exact initialization intent and image/resources".into()));
            }
        } else {
            self.require_heartbox_current(request.id).await?;
            self.heartbox_binding(request.user, &request.team, request.id)
                .await?;
            let state: String = self
                .pool
                .get()
                .await?
                .query_one(
                    "SELECT state FROM fleet_environments WHERE attempt_id=$1",
                    &[&request.id],
                )
                .await?
                .get(0);
            if state != "creating" {
                return Err(Error::Conflict(
                    "Heartbox create requires a recorded creation intent".into(),
                ));
            }
        }
        let who = Principal::User {
            id: request.user,
            instance_admin: false,
            via: crate::principal::Via::Internal,
        };
        let spec = NewMachine {
            name: heartbox_name(request.id),
            image: request.config.image,
            vcpus: request.config.vcpus,
            mem_mib: request.config.mem_mib,
            disk_gib: request.config.disk_gib,
            region: request.config.region,
        };
        self.create_machine_from(&who, &request.team, &spec, None, Some(request.id))
            .await
    }

    /// Observe the actual enrolled host without converting a transport error to absence.
    pub(crate) async fn observe_heartbox(
        &self,
        user: Uuid,
        team: &str,
        id: Uuid,
    ) -> Result<Option<Machine>> {
        self.heartbox_binding(user, team, id).await?;
        let Some((mut machine, host, _)) = self.owned_heartbox_machine(team, id).await? else {
            // Creation reserves the UUID before any host mutation; deletion
            // retires it only after independently observing host absence.
            return Ok(None);
        };
        let Some(view) = self.heartbox_live_view(&host, &machine).await? else {
            return Ok(None);
        };
        machine.state = view
            .pointer("/power/state")
            .and_then(Value::as_str)
            .filter(|state| matches!(*state, "running" | "stopped"))
            .ok_or_else(|| {
                Error::Host("native Heartbox inventory has no valid power state".into())
            })?
            .to_owned();
        machine.last_stop = view
            .pointer("/power/last_stop")
            .and_then(Value::as_str)
            .map(str::to_owned);
        machine.guest_ip = view
            .get("guest_ip")
            .and_then(Value::as_str)
            .map(str::to_owned);
        machine.guest_host_key = view
            .get("host_key")
            .and_then(Value::as_str)
            .map(str::to_owned);
        Ok(Some(machine))
    }

    pub(crate) async fn heartbox_binding(&self, user: Uuid, team: &str, id: Uuid) -> Result<()> {
        if let Some(session) = crate::heartbox::HeartboxStore::new(self.pool.clone())
            .session_binding(id)
            .await?
        {
            if session.owner_id != user || session.team != team || session.resource_id != id {
                return Err(Error::Denied(
                    "standalone Heartbox is owned by another initiating person".into(),
                ));
            }
            return Ok(());
        }

        let bound: bool = self.pool.get().await?.query_one(
            "SELECT EXISTS(SELECT 1 FROM fleet_environments e JOIN fleet_attempts a ON a.id=e.attempt_id JOIN fleet_items i ON i.id=a.item_id JOIN fleet_runs r ON r.id=i.run_id JOIN teams t ON t.id=r.team_id WHERE a.id=$1 AND r.started_by=$2 AND t.slug=$3 AND e.backend='heartbox' AND e.ownership_name=$4 AND (e.resource_id IS NULL OR e.resource_id=$1::text))",
            &[&id,&user,&team,&heartbox_name(id)],
        ).await?.get(0);
        if !bound {
            return Err(Error::Conflict(
                "native Heartbox is not bound to this initiating person, team and attempt".into(),
            ));
        }
        Ok(())
    }

    /// Gate every delete entry point, including the ordinary machine API.
    pub(super) async fn require_heartbox_delete(&self, id: Uuid) -> Result<bool> {
        if crate::heartbox::HeartboxStore::new(self.pool.clone())
            .deletion_allowed(id)
            .await?
        {
            return Ok(true);
        }

        let row = self.pool.get().await?.query_opt(
            "SELECT e.state,e.joined,(a.receipt IS NOT NULL OR EXISTS(SELECT 1 FROM fleet_diagnostic_retention d WHERE d.attempt_id=a.id AND d.epoch=a.epoch AND d.resource_id=e.resource_id AND d.delete_after<=clock_timestamp() AND d.receipt IS NOT NULL)) FROM fleet_environments e JOIN fleet_attempts a ON a.id=e.attempt_id WHERE e.backend='heartbox' AND e.attempt_id=$1",
            &[&id],
        ).await?;
        let Some(row) = row else {
            return Ok(false);
        };
        if row.get::<_, String>(0) != "destroying"
            || !row.get::<_, bool>(1)
            || !row.get::<_, bool>(2)
        {
            return Err(Error::Conflict(
                "Heartbox deletion requires fleet cleanup intent, joined execution and a durable artifact or due diagnostic receipt".into(),
            ));
        }
        Ok(true)
    }

    pub(super) async fn heartbox_live_view(
        &self,
        host: &Host,
        machine: &Machine,
    ) -> Result<Option<Value>> {
        let inventory = self.rpc.call(host, &json!({"op":"list"})).await?;
        let inventory = inventory.as_array().ok_or_else(|| {
            Error::Host("native Heartbox host inventory is not a machine list".into())
        })?;
        let mut matching = inventory.iter().filter(|view| {
            view.get("name").and_then(Value::as_str) == Some(machine.host_machine_name.as_str())
        });
        let Some(view) = matching.next() else {
            let present = self
                .rpc
                .call(
                    host,
                    &json!({"op":"resource_presence","name":machine.host_machine_name}),
                )
                .await?
                .as_bool()
                .ok_or_else(|| {
                    Error::Host("native Heartbox resource presence is not a boolean".into())
                })?;
            if present {
                return Err(Error::Conflict(
                    "native Heartbox has an unrecorded resource; creation or cleanup remains uncertain".into(),
                ));
            }
            return Ok(None);
        };
        if matching.next().is_some()
            || view.get("image").and_then(Value::as_str) != Some(machine.image.as_str())
            || view.get("vcpus").and_then(Value::as_i64) != Some(i64::from(machine.vcpus))
            || view.get("mem_mib").and_then(Value::as_i64) != Some(i64::from(machine.mem_mib))
            || view.get("disk_gib").and_then(Value::as_i64) != machine.disk_gib.map(i64::from)
        {
            return Err(Error::Conflict(
                "native Heartbox host inventory differs from its reserved machine identity or resources".into(),
            ));
        }
        Ok(Some(view.clone()))
    }

    pub(super) async fn verify_heartbox_absent(
        &self,
        host: &Host,
        machine: &Machine,
    ) -> Result<()> {
        if self.heartbox_live_view(host, machine).await?.is_some() {
            return Err(Error::Host(
                "native Heartbox deletion is pending; host still reports its exact resource".into(),
            ));
        }
        Ok(())
    }

    pub(crate) async fn start_heartbox(&self, user: Uuid, team: &str, id: Uuid) -> Result<Machine> {
        self.heartbox_binding(user, team, id).await?;
        self.require_heartbox_current(id).await?;
        self.start_machine(
            &Principal::User {
                id: user,
                instance_admin: false,
                via: crate::principal::Via::Internal,
            },
            team,
            &heartbox_name(id),
        )
        .await
    }
    pub(crate) async fn stop_heartbox(&self, user: Uuid, team: &str, id: Uuid) -> Result<Machine> {
        self.heartbox_binding(user, team, id).await?;
        let (machine, host, target) = self
            .owned_heartbox_machine(team, id)
            .await?
            .ok_or_else(|| Error::NotFound(format!("no native Heartbox {id}")))?;
        // Stopping admitted work uses historical ownership after revocation.
        let authority = self.heartbox_cleanup_authority(id).await?;
        self.stop_admitted_machine(
            &Principal::System,
            &machine,
            &host,
            target,
            json!({"heartbox_attempt":id,"initiating_user":user,"authority":authority}),
        )
        .await
        .map(|(machine, _)| machine)
    }
    pub(crate) async fn destroy_heartbox(&self, user: Uuid, team: &str, id: Uuid) -> Result<()> {
        self.heartbox_binding(user, team, id).await?;
        self.require_heartbox_delete(id).await?;
        let Some((machine, host, target)) = self.owned_heartbox_machine(team, id).await? else {
            // Catalog retirement follows independent host absence. A lost
            // completed reply may finish this existing delete intent.
            return Ok(());
        };
        let authority = self.heartbox_cleanup_authority(id).await?;
        self.delete_admitted_machine(
            &Principal::System,
            &machine,
            &host,
            target,
            json!({"name":machine.name,"heartbox_attempt":id,"initiating_user":user,"authority":authority}),
        )
        .await
    }

    async fn heartbox_cleanup_authority(&self, id: Uuid) -> Result<&'static str> {
        Ok(
            if crate::heartbox::HeartboxStore::new(self.pool.clone())
                .session_binding(id)
                .await?
                .is_some()
            {
                "owned-heartbox-cleanup"
            } else {
                "owned-fleet-cleanup"
            },
        )
    }

    /// Resolve only a previously checked historical binding, without current
    /// membership or the ordinary machine API's broader authorization surface.
    async fn owned_heartbox_machine(
        &self,
        team: &str,
        id: Uuid,
    ) -> Result<Option<(Machine, Host, Target)>> {
        let client = self.pool.get().await?;
        let Some(machine) = registry::machine_by_id(&*client, id).await? else {
            return Ok(None);
        };
        let bound_team = registry::team_by_slug(&*client, team)
            .await?
            .ok_or_else(|| Error::Conflict("Heartbox historical team is missing".into()))?;
        if machine.id != id
            || machine.team_id != bound_team.id
            || machine.name != heartbox_name(id)
            || machine.host_machine_name != host_machine_name(id)
        {
            return Err(Error::Conflict(
                "Heartbox registry identity differs from its fleet attempt".into(),
            ));
        }
        let host = registry::host_by_id(&*client, machine.host_id)
            .await?
            .ok_or_else(|| Error::Host("native Heartbox enrolled host is missing".into()))?;
        let target = Target {
            team: Some(machine.team_id),
            machine: Some(id),
            host: Some(host.id),
        };
        Ok(Some((machine, host, target)))
    }
    /// Shared start/tunnel routes must not revive cancelled disposable work.
    /// Release the lookup connection before FleetStore checks current authority;
    /// callers enter here before taking a machine lock or activity ticket.
    /// Every reach of every machine comes here, so one statement reads both
    /// bindings: an ordinary machine, bound to neither, costs one query.
    pub(super) async fn require_heartbox_machine_current(&self, id: Uuid) -> Result<()> {
        let (standalone, fleet) = {
            let client = self.pool.get().await?;
            let row = client
                .query_one(
                    "SELECT (SELECT epoch FROM heartbox_sessions WHERE id=$1),
                            (SELECT a.epoch FROM fleet_environments e JOIN fleet_attempts a ON a.id=e.attempt_id WHERE e.backend='heartbox' AND e.attempt_id=$1)",
                    &[&id],
                )
                .await?;
            (row.get::<_, Option<i64>>(0), row.get::<_, Option<i64>>(1))
        };
        if let Some(epoch) = standalone {
            return crate::heartbox::HeartboxStore::new(self.pool.clone())
                .require_current(id, epoch)
                .await
                .map(|_| ());
        }
        if let Some(epoch) = fleet {
            require_current(&self.pool, Ownership { attempt: id, epoch }).await?;
        }
        Ok(())
    }

    pub(crate) async fn require_heartbox_current(&self, id: Uuid) -> Result<()> {
        let standalone = crate::heartbox::HeartboxStore::new(self.pool.clone());
        if let Some(session) = standalone.session_binding(id).await? {
            return standalone
                .require_current(id, session.epoch)
                .await
                .map(|_| ());
        }

        let epoch: i64 = self
            .pool
            .get()
            .await?
            .query_one("SELECT epoch FROM fleet_attempts WHERE id=$1", &[&id])
            .await?
            .get(0);
        require_current(&self.pool, Ownership { attempt: id, epoch }).await
    }
}

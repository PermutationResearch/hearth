//! Rows the control plane keeps, and how they are read.

use serde::Serialize;
use tokio_postgres::{GenericClient, Row};
use uuid::Uuid;

use crate::Result;
use crate::authz::{MachineRole, TeamRole};

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Team {
    pub id: Uuid,
    pub slug: String,
    pub name: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Host {
    pub id: Uuid,
    pub name: String,
    pub ssh_user: String,
    pub ssh_address: String,
    pub ssh_port: i32,
    pub ssh_host_key: String,
    pub region: String,
    pub arch: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Machine {
    pub id: Uuid,
    pub team_id: Uuid,
    pub name: String,
    pub host_id: Uuid,
    pub host_machine_name: String,
    pub image: String,
    pub vcpus: i32,
    pub mem_mib: i32,
    pub disk_gib: Option<i32>,
    pub state: String,
    pub last_stop: Option<String>,
    pub guest_ip: Option<String>,
    pub guest_host_key: Option<String>,
    pub idle_stop_minutes: i32,
    pub cloned_from: Option<Uuid>,
}

pub const MACHINE_COLUMNS: &str = "id, team_id, name, host_id, host_machine_name, image, vcpus, \
     mem_mib, disk_gib, state, last_stop, guest_ip, guest_host_key, idle_stop_minutes, cloned_from";

impl Machine {
    pub fn from_row(row: &Row) -> Machine {
        Machine {
            id: row.get("id"),
            team_id: row.get("team_id"),
            name: row.get("name"),
            host_id: row.get("host_id"),
            host_machine_name: row.get("host_machine_name"),
            image: row.get("image"),
            vcpus: row.get("vcpus"),
            mem_mib: row.get("mem_mib"),
            disk_gib: row.get("disk_gib"),
            state: row.get("state"),
            last_stop: row.get("last_stop"),
            guest_ip: row.get("guest_ip"),
            guest_host_key: row.get("guest_host_key"),
            idle_stop_minutes: row.get("idle_stop_minutes"),
            cloned_from: row.get("cloned_from"),
        }
    }
}

const HOST_COLUMNS: &str = "id, name, ssh_user, ssh_address, ssh_port, ssh_host_key, region, arch";

impl Host {
    fn from_row(row: &Row) -> Host {
        Host {
            id: row.get("id"),
            name: row.get("name"),
            ssh_user: row.get("ssh_user"),
            ssh_address: row.get("ssh_address"),
            ssh_port: row.get("ssh_port"),
            ssh_host_key: row.get("ssh_host_key"),
            region: row.get("region"),
            arch: row.get("arch"),
        }
    }
}

pub async fn team_by_slug(client: &impl GenericClient, slug: &str) -> Result<Option<Team>> {
    Ok(client
        .query_opt("SELECT id, slug, name FROM teams WHERE slug = $1", &[&slug])
        .await?
        .map(|row| Team {
            id: row.get(0),
            slug: row.get(1),
            name: row.get(2),
        }))
}

pub async fn team_role(
    client: &impl GenericClient,
    team: Uuid,
    user: Uuid,
) -> Result<Option<TeamRole>> {
    let role: Option<String> = client
        .query_opt(
            "SELECT role FROM team_members WHERE team_id = $1 AND user_id = $2",
            &[&team, &user],
        )
        .await?
        .map(|row| row.get(0));
    Ok(role.as_deref().map(parse_team_role))
}

pub async fn machine_role(
    client: &impl GenericClient,
    machine: Uuid,
    user: Uuid,
) -> Result<Option<MachineRole>> {
    let role: Option<String> = client
        .query_opt(
            "SELECT role FROM machine_grants WHERE machine_id = $1 AND user_id = $2",
            &[&machine, &user],
        )
        .await?
        .map(|row| row.get(0));
    Ok(role.as_deref().map(parse_machine_role))
}

pub async fn machine_by_name(
    client: &impl GenericClient,
    team: Uuid,
    name: &str,
) -> Result<Option<Machine>> {
    Ok(client
        .query_opt(
            &format!("SELECT {MACHINE_COLUMNS} FROM machines WHERE team_id = $1 AND name = $2"),
            &[&team, &name],
        )
        .await?
        .map(|row| Machine::from_row(&row)))
}

pub async fn machine_by_id(client: &impl GenericClient, id: Uuid) -> Result<Option<Machine>> {
    Ok(client
        .query_opt(
            &format!("SELECT {MACHINE_COLUMNS} FROM machines WHERE id = $1"),
            &[&id],
        )
        .await?
        .map(|row| Machine::from_row(&row)))
}

pub async fn host_by_id(client: &impl GenericClient, id: Uuid) -> Result<Option<Host>> {
    Ok(client
        .query_opt(
            &format!("SELECT {HOST_COLUMNS} FROM hosts WHERE id = $1"),
            &[&id],
        )
        .await?
        .map(|row| Host::from_row(&row)))
}

pub async fn host_by_name(client: &impl GenericClient, name: &str) -> Result<Option<Host>> {
    Ok(client
        .query_opt(
            &format!("SELECT {HOST_COLUMNS} FROM hosts WHERE name = $1"),
            &[&name],
        )
        .await?
        .map(|row| Host::from_row(&row)))
}

pub async fn hosts(client: &impl GenericClient) -> Result<Vec<Host>> {
    Ok(client
        .query(
            &format!("SELECT {HOST_COLUMNS} FROM hosts ORDER BY enrolled_at, name"),
            &[],
        )
        .await?
        .iter()
        .map(Host::from_row)
        .collect())
}

pub fn parse_team_role(role: &str) -> TeamRole {
    match role {
        "owner" => TeamRole::Owner,
        "admin" => TeamRole::Admin,
        _ => TeamRole::Member,
    }
}

pub fn parse_machine_role(role: &str) -> MachineRole {
    match role {
        "owner" => MachineRole::Owner,
        "editor" => MachineRole::Editor,
        _ => MachineRole::Viewer,
    }
}

pub fn team_role_str(role: TeamRole) -> &'static str {
    match role {
        TeamRole::Member => "member",
        TeamRole::Admin => "admin",
        TeamRole::Owner => "owner",
    }
}

pub fn machine_role_str(role: MachineRole) -> &'static str {
    match role {
        MachineRole::Viewer => "viewer",
        MachineRole::Editor => "editor",
        MachineRole::Owner => "owner",
    }
}

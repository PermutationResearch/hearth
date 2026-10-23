//! A thread on a running machine with a native provider binding, shared by
//! the native provider tests; each uses part of it.
#![allow(dead_code)]

use crate::common;
use common::TestDb;
use hearth_control::threads::ProviderSessions;
use hearth_provider_registry::*;
use serde_json::json;
use std::{
    collections::BTreeSet,
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use uuid::Uuid;
pub struct Fixture {
    pub db: TestDb,
    pub store: ProviderSessions,
    pub thread: Uuid,
    pub person: Uuid,
    pub machine: Uuid,
    pub team: Uuid,
}
pub fn unix() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64
}
pub async fn fixture_for(registry: ProviderRegistry, provider: ProviderId) -> Fixture {
    fixture_with_migrations(registry, provider, hearth_control::db::MIGRATIONS).await
}
pub async fn fixture_with_migrations(
    registry: ProviderRegistry,
    provider: ProviderId,
    migrations: &[hearth_control::db::Migration],
) -> Fixture {
    let db = TestDb::with_migrations(migrations).await;
    let c = db.connect().await;
    let person = Uuid::new_v4();
    let team = Uuid::new_v4();
    let host = Uuid::new_v4();
    let machine = Uuid::new_v4();
    let thread = Uuid::new_v4();
    c.execute("INSERT INTO users(id,oidc_issuer,oidc_subject,unix_name,unix_uid) VALUES($1,'test','person','alice',2000)",&[&person]).await.unwrap();
    c.execute(
        "INSERT INTO teams(id,slug,name) VALUES($1,'runtime','Runtime')",
        &[&team],
    )
    .await
    .unwrap();
    c.execute(
        "INSERT INTO team_members(team_id,user_id,role) VALUES($1,$2,'owner')",
        &[&team, &person],
    )
    .await
    .unwrap();
    c.execute("INSERT INTO hosts(id,name,ssh_user,ssh_address,ssh_port,ssh_host_key,region,arch) VALUES($1,'host','operator','localhost',22,'fixture-key','test','aarch64')",&[&host]).await.unwrap();
    c.execute("INSERT INTO machines(id,team_id,name,host_id,host_machine_name,image,vcpus,mem_mib,state) VALUES($1,$2,'dev',$3,'m-0123456789ab','ubuntu',1,512,'running')",&[&machine,&team,&host]).await.unwrap();
    // Being a team owner is no role on the machine: whoever creates one is
    // granted owner, as `Control::create_machine` does.
    c.execute(
        "INSERT INTO machine_grants(machine_id,user_id,role) VALUES($1,$2,'owner')",
        &[&machine, &person],
    )
    .await
    .unwrap();
    let binding = registry
        .resolve(&SelectionRequest {
            provider: Some(provider),
            platform: Platform::LINUX_AARCH64,
            route: ModelRoute {
                id: "managed".into(),
                api: ModelApi::OpenaiResponses,
                authorized: true,
            },
            authorized_providers: BTreeSet::from([provider]),
            negotiated: Some(CapabilitySet::all()),
            policy: PolicySnapshot::new("policy-v1", CapabilitySet::all()).unwrap(),
            required: CapabilitySet::from([Capability::TextPrompt]),
        })
        .unwrap();
    let binding: serde_json::Value = serde_json::from_str(&binding.encode().unwrap()).unwrap();
    c.execute("INSERT INTO threads(id,team_id,machine_id,started_by,title,model,profile_digest,provider,provider_binding,workdir,state,lease_owner,lease_expires_at) VALUES($1,$2,$3,$4,'work','managed','fixture',$6,$5,'/home/alice/project','running','control-tests',clock_timestamp()+interval '5 minutes')",&[&thread,&team,&machine,&person,&binding,&provider.as_str()]).await.unwrap();
    c.execute(
        "INSERT INTO machine_event_counters(machine_id,seq) VALUES($1,1)",
        &[&machine],
    )
    .await
    .unwrap();
    c.execute("INSERT INTO thread_events(thread_id,seq,machine_id,machine_seq,actor_kind,actor_user,kind,payload) VALUES($1,1,$2,1,'user',$3,'user.message',$4)",&[&thread,&machine,&person,&json!({"text":"work"})]).await.unwrap();
    c.execute(
        "UPDATE machine_event_counters SET seq=seq+1 WHERE machine_id=$1",
        &[&machine],
    )
    .await
    .unwrap();
    c.execute("INSERT INTO thread_events(thread_id,seq,machine_id,machine_seq,actor_kind,kind,payload) VALUES($1,2,$2,2,'system','turn.started','{}')",&[&thread,&machine]).await.unwrap();
    let store = ProviderSessions::new(
        db.pool.clone(),
        "control-tests",
        registry,
        Duration::from_secs(30),
    )
    .unwrap();
    Fixture {
        db,
        store,
        thread,
        person,
        machine,
        team,
    }
}

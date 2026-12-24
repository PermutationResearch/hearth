use crate::common;

use common::{FakeRpc, World};
use hearth_control::authz::TeamRole;
use hearth_control::principal::Principal;
use hearth_control::service::Control;
use hearth_control::{Error, db};
use serde_json::json;
use std::time::Duration;
use uuid::Uuid;

#[tokio::test]
async fn duplicate_team_is_reported_and_audited_with_one_connection() {
    let w = World::new().await;
    let pool = db::pool(&w.db.url, 1).unwrap();
    let control = Control::new(pool.clone(), FakeRpc::new());
    let result = tokio::time::timeout(
        Duration::from_secs(2),
        control.create_team(&Principal::LocalAdmin, "acme", "duplicate"),
    )
    .await;
    assert!(matches!(
        result.expect("duplicate audit must not wait for its own connection"),
        Err(Error::Conflict(_))
    ));
    let client = w.db.connect().await;
    let count: i64 = client
        .query_one(
            "SELECT count(*) FROM audit_events WHERE action='team.create' AND outcome='failed'",
            &[],
        )
        .await
        .unwrap()
        .get(0);
    assert_eq!(count, 1);
    drop(client);
    drop(control);
    pool.close();
    w.db.drop_db().await;
}

#[tokio::test]
async fn owner_only_denials_are_audited_with_one_connection() {
    let w = World::new().await;
    let pool = db::pool(&w.db.url, 1).unwrap();
    let control = Control::new(pool.clone(), FakeRpc::new());
    let result = tokio::time::timeout(
        Duration::from_secs(2),
        control.add_member(&w.dave, "acme", w.carol.user_id().unwrap(), TeamRole::Owner),
    )
    .await;
    assert!(matches!(
        result.expect("denial audit must not wait for its own connection"),
        Err(Error::Denied(_))
    ));
    let result = tokio::time::timeout(
        Duration::from_secs(2),
        control.set_member_role(&w.dave, "acme", w.bob_id, TeamRole::Owner),
    )
    .await;
    assert!(matches!(
        result.expect("role-change denial must not wait for its own connection"),
        Err(Error::Denied(_))
    ));
    let client = w.db.connect().await;
    let count: i64 = client.query_one("SELECT count(*) FROM audit_events WHERE action='team.members' AND outcome='denied' AND detail->>'needs'='owner'", &[]).await.unwrap().get(0);
    assert_eq!(count, 2);
    drop(client);
    drop(control);
    pool.close();
    w.db.drop_db().await;
}

#[tokio::test]
async fn host_inventory_check_works_with_one_connection() {
    let w = World::new().await;
    let pool = db::pool(&w.db.url, 1).unwrap();
    let control = Control::new(pool.clone(), FakeRpc::new());
    let result = tokio::time::timeout(
        Duration::from_secs(2),
        control.check_host(&Principal::LocalAdmin, "h1"),
    )
    .await;
    assert!(
        result
            .expect("host check must not wait for its own connection")
            .is_ok()
    );
    drop(control);
    pool.close();
    w.db.drop_db().await;
}

#[tokio::test]
async fn malformed_host_inventory_does_not_drop_templates_or_images() {
    let w = World::new().await;
    let client = w.db.connect().await;
    let host: Uuid = client
        .query_one("SELECT id FROM hosts WHERE name='h1'", &[])
        .await
        .unwrap()
        .get(0);
    let template = Uuid::new_v4();
    client
        .execute(
            "UPDATE hosts SET images=ARRAY['ubuntu'] WHERE id=$1",
            &[&host],
        )
        .await
        .unwrap();
    client.execute("INSERT INTO image_templates (id,team_id,name,manifest_sha256,os,size_gib,system,provenance) VALUES ($1,$2,'template',$3,'ubuntu',2,'x86_64-linux','{}')", &[&template, &w.team.id, &"a".repeat(64)]).await.unwrap();
    client.execute("INSERT INTO template_hosts (host_id,artifact,template_id,host_image,receipt) VALUES ($1,$2,$3,'image','{}')", &[&host, &"b".repeat(32), &template]).await.unwrap();
    drop(client);
    for invalid in [
        json!({"invalid":"inventory"}),
        json!([{"artifact":"b".repeat(32)}]),
        json!([{"name":"bad name","artifact":"b".repeat(32)}]),
        json!([{"name":"image","artifact":42}]),
        json!([{"name":"image","artifact":"invalid"}]),
    ] {
        w.control.rpc().reply_next(invalid.clone());
        assert!(
            w.control
                .check_host(&Principal::LocalAdmin, "h1")
                .await
                .is_err(),
            "{invalid}"
        );
    }
    let client = w.db.connect().await;
    let images: Vec<String> = client
        .query_one("SELECT images FROM hosts WHERE id=$1", &[&host])
        .await
        .unwrap()
        .get(0);
    let receipts: i64 = client
        .query_one(
            "SELECT count(*) FROM template_hosts WHERE host_id=$1",
            &[&host],
        )
        .await
        .unwrap()
        .get(0);
    assert_eq!(images, ["ubuntu"]);
    assert_eq!(receipts, 1);
    drop(client);
    w.db.drop_db().await;
}

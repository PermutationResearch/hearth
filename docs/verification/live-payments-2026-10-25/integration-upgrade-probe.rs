//! Disposable integration acceptance probe: copy into hearth-control/tests/
//! payment_integration_upgrade_probe.rs; requires Fleet52/53 and payments54-57.
mod common;
use axum::http::StatusCode;
use common::harness::Harness;
use serde_json::{Value, json};

fn profile() -> Value {
    json!({
        "schemaVersion":1,"id":"research","name":"Research",
        "layout":{"kind":"row","children":[
            {"kind":"column","children":[
                {"kind":"slot","slot":"conversation","weight":8},
                {"kind":"slot","slot":"composer","weight":2}
            ]},
            {"kind":"tabs","children":[{"kind":"slot","slot":"artifacts"}]}
        ]},
        "appearance":{"palette":"paper","density":"comfortable","replyWidth":720},
        "renderers":{"tool":"compact","messages":"plain","artifact":"panel"}
    })
}

#[tokio::test]
async fn payment_database_at_57_accepts_missing_fleet_migrations_and_preserves_login() {
    use std::time::Duration;

    use hearth_control::{db, models::Models, threads::Threads};

    let previous: Vec<db::Migration> = db::MIGRATIONS
        .iter()
        .filter(|migration| ![52, 53].contains(&migration.version))
        .map(|migration| db::Migration {
            version: migration.version,
            name: migration.name,
            sql: migration.sql,
        })
        .collect();
    assert_eq!(db::MIGRATIONS.len() - previous.len(), 2);
    let database = common::TestDb::with_migrations(&previous).await;
    let h = Harness::attach(&database.url, |pool| {
        Threads::new(pool, Models::default(), Duration::from_secs(30))
    })
    .await;
    let token = h.login("alice").await;
    let (status, before, _) = h.call("GET", "/api/v1/me", Some(&token), None).await;
    assert_eq!(status, StatusCode::OK, "{before}");

    let (mut owner, connection) = tokio_postgres::connect(&database.url, tokio_postgres::NoTls)
        .await
        .unwrap();
    let connection = tokio::spawn(connection);
    let maximum: i32 = owner
        .query_one("SELECT max(version) FROM schema_migrations", &[])
        .await
        .unwrap()
        .get(0);
    assert_eq!(maximum, 57);
    assert_eq!(db::migrate(&mut owner).await.unwrap(), vec![52, 53]);
    assert!(db::migrate(&mut owner).await.unwrap().is_empty());
    for table in [
        "fleet_runs",
        "fleet_diagnostic_retention",
        "commerce_purchases",
    ] {
        let present: bool = owner
            .query_one("SELECT to_regclass($1) IS NOT NULL", &[&table])
            .await
            .unwrap()
            .get(0);
        assert!(present, "combined schema missing {table}");
    }
    drop(owner);
    connection.await.unwrap().unwrap();

    let (status, saved, _) = h
        .call("POST", "/api/v1/ui-profiles", Some(&token), Some(profile()))
        .await;
    assert_eq!(status, StatusCode::OK, "{saved}");
    let (status, after, _) = h.call("GET", "/api/v1/me", Some(&token), None).await;
    assert_eq!(status, StatusCode::OK, "{after}");
    assert_eq!(
        after, before,
        "an existing authenticated identity survives migration"
    );
    let (status, wallets, _) = h.call("GET", "/api/v1/wallets", Some(&token), None).await;
    assert_eq!(status, StatusCode::OK, "{wallets}");
    assert_eq!(wallets, json!({"available":false,"wallets":[]}));
    drop(h);
    database.drop_db().await;
}

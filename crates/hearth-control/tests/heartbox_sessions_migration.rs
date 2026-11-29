//! Standalone schema installs forward without rewriting fleet or identity history.
use crate::common;
use common::TestDb;
use hearth_control::db::{MIGRATIONS, migrate_with};
use uuid::Uuid;

#[tokio::test]
async fn fresh_schema_installs_separate_standalone_tables_without_fleet_rows() {
    let db = TestDb::new().await;
    let c = db.connect().await;
    let row=c.query_one("SELECT (SELECT count(*) FROM schema_migrations WHERE version=61),(SELECT count(*) FROM fleet_runs),to_regclass('public.heartbox_sessions') IS NOT NULL,to_regclass('public.heartbox_commands') IS NOT NULL,to_regclass('public.heartbox_artifacts') IS NOT NULL,to_regclass('public.heartbox_events') IS NOT NULL",&[]).await.unwrap();
    assert_eq!(row.get::<_, i64>(0), 1);
    assert_eq!(row.get::<_, i64>(1), 0);
    for i in 2..6 {
        assert!(row.get::<_, bool>(i), "standalone table {i} missing");
    }
}
#[tokio::test]
async fn upgrade_preserves_existing_identity_and_migration_sixty_receipt() {
    let before = MIGRATIONS
        .iter()
        .filter(|m| m.version <= 60)
        .map(|m| hearth_control::db::Migration {
            version: m.version,
            name: m.name,
            sql: m.sql,
        })
        .collect::<Vec<_>>();
    let db = TestDb::with_migrations(&before).await;
    let mut c = db.connect().await;
    let id = Uuid::new_v4();
    c.execute("INSERT INTO users(id,oidc_issuer,oidc_subject,email,unix_name,unix_uid) VALUES($1,'upgrade','retained','retained@example.test','retained',2000)",&[&id]).await.unwrap();
    let old: String = c
        .query_one("SELECT sha256 FROM schema_migrations WHERE version=60", &[])
        .await
        .unwrap()
        .get(0);
    let applied = migrate_with(&mut c, MIGRATIONS).await.unwrap();
    // Every registered migration after 60, so later migrations need no edit here.
    let forward: Vec<i32> = MIGRATIONS
        .iter()
        .map(|m| m.version)
        .filter(|v| *v > 60)
        .collect();
    assert_eq!(forward.first(), Some(&61));
    assert_eq!(applied, forward);
    let row=c.query_one("SELECT unix_name,unix_uid,(SELECT sha256 FROM schema_migrations WHERE version=60) FROM users WHERE id=$1",&[&id]).await.unwrap();
    assert_eq!(row.get::<_, String>(0), "retained");
    assert_eq!(row.get::<_, i32>(1), 2000);
    assert_eq!(row.get::<_, String>(2), old);
}

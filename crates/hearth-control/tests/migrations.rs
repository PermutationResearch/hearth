mod common;

use common::TestDb;
use hearth_control::db::{MIGRATIONS, Migration, migrate, migrate_with};

#[tokio::test]
async fn migrating_twice_changes_nothing() {
    let db = TestDb::new().await;
    let mut client = db.connect().await;
    assert!(migrate(&mut client).await.unwrap().is_empty());
    db.drop_db().await;
}

#[tokio::test]
async fn a_migration_edited_after_it_was_applied_is_refused() {
    let db = TestDb::new().await;
    let mut client = db.connect().await;
    // Every migration as shipped, except that 1 now has different text.
    let edited: Vec<Migration> = MIGRATIONS
        .iter()
        .map(|m| Migration {
            version: m.version,
            name: m.name,
            sql: if m.version == 1 { "SELECT 1" } else { m.sql },
        })
        .collect();
    let err = migrate_with(&mut client, &edited).await.unwrap_err();
    assert!(
        err.message().contains("changed after it was applied"),
        "{err}"
    );
    db.drop_db().await;
}

#[tokio::test]
async fn a_database_newer_than_the_binary_is_refused() {
    let db = TestDb::new().await;
    let mut client = db.connect().await;
    client
        .execute(
            "INSERT INTO schema_migrations (version, name, sha256) VALUES (999, 'future', 'x')",
            &[],
        )
        .await
        .unwrap();
    let err = migrate(&mut client).await.unwrap_err();
    assert!(err.message().contains("newer than this code"), "{err}");
    db.drop_db().await;
}

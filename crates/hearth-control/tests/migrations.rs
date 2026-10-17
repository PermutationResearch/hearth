mod common;

use common::TestDb;
use hearth_control::db::{MIGRATIONS, Migration, migrate, migrate_with};
use uuid::Uuid;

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

/// Migration 8 numbers the events already written, per machine, in the order
/// they were written; afterwards the counter is the only way to a number.
#[tokio::test]
async fn machine_event_order_numbers_existing_events_and_then_guards_the_counter() {
    let db = TestDb::with_migrations(&MIGRATIONS[..7]).await;
    let mut client = db.connect().await;
    let (user, team, m1, m2) = (
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
    );
    let (a, b, c) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
    client
        .execute(
            "INSERT INTO users (id, oidc_issuer, oidc_subject) VALUES ($1, 'i', 's')",
            &[&user],
        )
        .await
        .unwrap();
    client
        .execute(
            "INSERT INTO teams (id, slug, name) VALUES ($1, 'acme', 'Acme')",
            &[&team],
        )
        .await
        .unwrap();
    for (thread, machine) in [(a, m1), (b, m1), (c, m2)] {
        client
            .execute(
                "INSERT INTO threads (id, team_id, machine_id, started_by, title, model, profile_digest)
                 VALUES ($1, $2, $3, $4, 't', 'chat', 'd')",
                &[&thread, &team, &machine, &user],
            )
            .await
            .unwrap();
    }
    // Interleaved in time across threads a and b on m1; c alone on m2.
    for (thread, seq, second) in [
        (a, 1, 1),
        (b, 1, 2),
        (a, 2, 3),
        (c, 1, 4),
        (b, 2, 5),
        (a, 3, 6),
    ] {
        client
            .execute(
                "INSERT INTO thread_events (thread_id, seq, at, actor_kind, kind)
                 VALUES ($1, $2, timestamptz '2026-10-17 05:00:00+00' + make_interval(secs => $3), 'system', 'x')",
                &[&thread, &(seq as i64), &f64::from(second)],
            )
            .await
            .unwrap();
    }
    assert_eq!(
        migrate(&mut client).await.unwrap()[0],
        8,
        "8 is the next one applied"
    );
    let order: Vec<(Uuid, i64, i64)> = client
        .query(
            "SELECT thread_id, seq, machine_seq FROM thread_events WHERE machine_id = $1 ORDER BY machine_seq",
            &[&m1],
        )
        .await
        .unwrap()
        .iter()
        .map(|r| (r.get(0), r.get(1), r.get(2)))
        .collect();
    assert_eq!(
        order,
        [(a, 1, 1), (b, 1, 2), (a, 2, 3), (b, 2, 4), (a, 3, 5)]
    );
    let counter = |machine: Uuid| {
        let client = &client;
        async move {
            client
                .query_one(
                    "SELECT seq FROM machine_event_counters WHERE machine_id = $1",
                    &[&machine],
                )
                .await
                .unwrap()
                .get::<_, i64>(0)
        }
    };
    assert_eq!((counter(m1).await, counter(m2).await), (5, 1));

    // A number not taken from the counter is refused, and so is a counter
    // that does not step by one.
    let err = client
        .execute(
            "INSERT INTO thread_events (thread_id, seq, machine_id, machine_seq, actor_kind, kind)
             VALUES ($1, 4, $2, 6, 'system', 'x')",
            &[&a, &m1],
        )
        .await
        .unwrap_err();
    assert!(
        format!("{err:?}").contains("is not the machine counter"),
        "{err:?}"
    );
    let err = client
        .execute(
            "UPDATE machine_event_counters SET seq = seq + 2 WHERE machine_id = $1",
            &[&m1],
        )
        .await
        .unwrap_err();
    assert!(format!("{err:?}").contains("only steps by one"), "{err:?}");
    client
        .execute(
            "UPDATE machine_event_counters SET seq = seq + 1 WHERE machine_id = $1",
            &[&m1],
        )
        .await
        .unwrap();
    client
        .execute(
            "INSERT INTO thread_events (thread_id, seq, machine_id, machine_seq, actor_kind, kind)
             VALUES ($1, 4, $2, 6, 'system', 'x')",
            &[&a, &m1],
        )
        .await
        .unwrap();
    db.drop_db().await;
}

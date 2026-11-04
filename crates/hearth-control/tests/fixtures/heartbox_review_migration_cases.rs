//! A populated phase-1 database upgrades without rewriting its retained history.
use super::db_fixture::Database;
use futures_util::FutureExt;
use hearth_control::db::{self, Migration};
use hearth_control::heartbox::{CommandKind, OperationRequest};
use hearth_control::sshexec::Output;
use serde_json::{Value, json};
use std::panic::AssertUnwindSafe;
use uuid::Uuid;

#[tokio::test]
async fn populated_schema_sixty_one_upgrades_to_review_publication_without_rewriting_history() {
    let migrations = db::MIGRATIONS
        .iter()
        .filter(|m| m.version <= 61)
        .map(|m| Migration {
            version: m.version,
            name: m.name,
            sql: m.sql,
        })
        .collect::<Vec<_>>();
    let f = Database::with_migrations(&migrations).await;
    let result = AssertUnwindSafe(async {
        let exec = OperationRequest {
            id: Uuid::new_v4(),
            kind: CommandKind::Exec,
            payload: json!({"argv":["fixture-existing-exec"]}),
            timeout_secs: 30,
        };
        f.store
            .admit(
                &f.alice,
                f.session.id,
                &exec,
                &Database::settings(Vec::new()),
            )
            .await
            .unwrap();
        f.store
            .mark_running(f.session.id, exec.id, f.session.epoch)
            .await
            .unwrap();
        f.store
            .finish(
                f.session.id,
                exec.id,
                f.session.epoch,
                &Output {
                    stdout: vec![0, 255, 1],
                    stderr: b"old nonzero\n".to_vec(),
                    status: Some(17),
                    group_started: true,
                    cleanup_confirmed: true,
                    ..Output::default()
                },
                None,
            )
            .await
            .unwrap();
        let collect = OperationRequest {
            id: Uuid::new_v4(),
            kind: CommandKind::Collect,
            payload: json!({}),
            timeout_secs: 30,
        };
        f.store
            .admit(
                &f.alice,
                f.session.id,
                &collect,
                &Database::settings(Vec::new()),
            )
            .await
            .unwrap();
        f.store
            .mark_running(f.session.id, collect.id, f.session.epoch)
            .await
            .unwrap();
        let archive = b"retained phase1 archive\0\xff";
        let artifact = f
            .store
            .collect_artifact(
                f.session.id,
                collect.id,
                f.session.epoch,
                archive,
                json!({"phase":1}),
            )
            .await
            .unwrap();
        f.store
            .finish(
                f.session.id,
                collect.id,
                f.session.epoch,
                &Output {
                    status: Some(0),
                    group_started: true,
                    cleanup_confirmed: true,
                    ..Output::default()
                },
                None,
            )
            .await
            .unwrap();
        let mut owner = f.db.connect().await;
        let before: Value = owner
            .query_one(
                "SELECT to_jsonb(s) FROM heartbox_sessions s WHERE id=$1",
                &[&f.session.id],
            )
            .await
            .unwrap()
            .get(0);
        let command: Value = owner
            .query_one(
                "SELECT to_jsonb(c) FROM heartbox_commands c WHERE id=$1",
                &[&exec.id],
            )
            .await
            .unwrap()
            .get(0);
        let retained: Value = owner
            .query_one(
                "SELECT to_jsonb(a) FROM heartbox_artifacts a WHERE id=$1",
                &[&artifact.id],
            )
            .await
            .unwrap()
            .get(0);
        let old: String = owner
            .query_one("SELECT sha256 FROM schema_migrations WHERE version=61", &[])
            .await
            .unwrap()
            .get(0);
        // The store below is today's code, so the upgrade goes all the way.
        assert_eq!(
            db::migrate_with(&mut owner, db::MIGRATIONS).await.unwrap(),
            db::MIGRATIONS
                .iter()
                .map(|m| m.version)
                .filter(|version| *version > 61)
                .collect::<Vec<_>>()
        );
        assert_eq!(
            owner
                .query_one(
                    "SELECT to_jsonb(s) FROM heartbox_sessions s WHERE id=$1",
                    &[&f.session.id]
                )
                .await
                .unwrap()
                .get::<_, Value>(0),
            before
        );
        assert_eq!(
            owner
                .query_one(
                    "SELECT to_jsonb(c) FROM heartbox_commands c WHERE id=$1",
                    &[&exec.id]
                )
                .await
                .unwrap()
                .get::<_, Value>(0),
            command
        );
        assert_eq!(
            owner
                .query_one(
                    "SELECT to_jsonb(a) FROM heartbox_artifacts a WHERE id=$1",
                    &[&artifact.id]
                )
                .await
                .unwrap()
                .get::<_, Value>(0),
            retained
        );
        assert_eq!(
            owner
                .query_one("SELECT sha256 FROM schema_migrations WHERE version=61", &[])
                .await
                .unwrap()
                .get::<_, String>(0),
            old
        );
        let old_exec = f
            .store
            .command(&f.alice, f.session.id, exec.id)
            .await
            .unwrap();
        assert_eq!(old_exec.exit_code, Some(17));
        assert_eq!(
            super::db_fixture::chunk(
                &f.store
                    .artifact_chunk(&f.alice, f.session.id, artifact.id, 0, 1024)
                    .await
                    .unwrap()
            ),
            archive
        );
        std::fs::write(f.world.worker.join("selected.txt"), b"new phase2 review\n").unwrap();
        let review = f.review(&["selected.txt"]).await;
        assert_eq!(review.generation, 1);
        assert!(
            f.publications
                .admit_import(
                    &f.alice,
                    f.session.id,
                    review.review_id,
                    Uuid::new_v4(),
                    &f.project("true"),
                    30
                )
                .await
                .unwrap()
                .1
        );
    })
    .catch_unwind()
    .await;
    f.close().await;
    if let Err(panic) = result {
        std::panic::resume_unwind(panic);
    }
}

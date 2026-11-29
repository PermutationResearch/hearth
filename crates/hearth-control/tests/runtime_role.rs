//! The serving role (`db::RUNTIME_ROLE`) can do its work but cannot rewrite
//! history, not even by switching a trigger off. Needs the role once per
//! Postgres cluster (`docs/operations/database-roles.md`):
//! `CREATE ROLE hearth_app NOLOGIN; GRANT hearth_app TO <test login>;`
use crate::common;

use common::TestDb;
use hearth_control::db::{self, RUNTIME_ROLE};

async fn as_runtime(db: &TestDb) -> deadpool_postgres::ClientWrapper {
    let client = db.connect().await;
    let exists = client
        .query_opt(
            "SELECT 1 FROM pg_roles WHERE rolname = $1",
            &[&RUNTIME_ROLE],
        )
        .await
        .unwrap()
        .is_some();
    assert!(
        exists,
        "role {RUNTIME_ROLE} is missing: run `CREATE ROLE {RUNTIME_ROLE} NOLOGIN; \
         GRANT {RUNTIME_ROLE} TO <test login>;` once as a superuser"
    );
    client
        .batch_execute(&format!("SET ROLE {RUNTIME_ROLE}"))
        .await
        .unwrap();
    client
}

/// The SQLSTATE of `sql`, or `None` when it succeeded.
async fn code(client: &tokio_postgres::Client, sql: &str) -> Option<String> {
    client
        .batch_execute(sql)
        .await
        .err()
        .and_then(|e| e.code().map(|c| c.code().to_owned()))
}

const DENIED: Option<&str> = Some("42501");

#[tokio::test]
async fn the_runtime_role_works_but_cannot_rewrite_history() {
    let db = TestDb::new().await;
    let client = as_runtime(&db).await;
    for (sql, expected, why) in [
        (
            "INSERT INTO audit_events (actor_kind, action, outcome) VALUES ('system', 'test.ok', 'ok')",
            None,
            "appending audit rows is serving work",
        ),
        (
            "UPDATE machines SET idle_stop_minutes = 5 WHERE false",
            None,
            "mutable tables stay writable",
        ),
        (
            "UPDATE model_calls SET outcome = outcome WHERE false",
            None,
            "a ledger row is finished by UPDATE (its trigger allows once)",
        ),
        (
            "UPDATE audit_events SET action = 'x'",
            DENIED,
            "audit rows are never updated",
        ),
        (
            "DELETE FROM audit_events",
            DENIED,
            "audit rows are never deleted",
        ),
        (
            "DELETE FROM thread_events",
            DENIED,
            "the journal is never deleted",
        ),
        (
            "UPDATE thread_events SET kind = 'x'",
            DENIED,
            "the journal is never updated",
        ),
        (
            "DELETE FROM model_calls",
            DENIED,
            "ledger rows are never deleted",
        ),
        (
            "DELETE FROM ssh_certificates",
            DENIED,
            "certificate records are kept",
        ),
        ("TRUNCATE machines", DENIED, "nothing is truncated"),
        (
            "ALTER TABLE audit_events DISABLE TRIGGER audit_events_no_update_or_delete",
            DENIED,
            "only the owner can switch a guard off",
        ),
        (
            "UPDATE audit_chain_head SET seq = 0",
            DENIED,
            "the chain head moves only by trigger",
        ),
        (
            "INSERT INTO schema_migrations (version, name, sha256) VALUES (9999, 'x', 'x')",
            DENIED,
            "only `migrate` records migrations",
        ),
        (
            "SELECT set_config('hearth.redacting', 'on', false); UPDATE thread_events SET payload = payload",
            DENIED,
            "the redaction exception is no right to update the journal",
        ),
        (
            "INSERT INTO thread_event_redactions
                 (thread_id, seq, ordinal, profile_id, run_id, from_sha256, to_sha256, findings)
             VALUES (gen_random_uuid(), 1, 1, gen_random_uuid(), gen_random_uuid(),
                     sha256('a'), sha256('b'), '{}')",
            DENIED,
            "only redact_thread_event() writes a redaction record",
        ),
        (
            "SELECT redact_thread_event(gen_random_uuid(), 1, sha256('a'), '{}',
                                        gen_random_uuid(), gen_random_uuid(), '{}')",
            Some("P0001"),
            "the serving role may call redact_thread_event() (here: no such event)",
        ),
        (
            "INSERT INTO redaction_rule_sets (revision, generator, sources, global_allowlist)
             VALUES (repeat('a', 64), 1, '{}', '[]')",
            DENIED,
            "rule sets are generated at migrate, never by serving",
        ),
        (
            "INSERT INTO redaction_rules (revision, rule_id, source, spec)
             VALUES (repeat('a', 64), 'x', 'hearth', '{}')",
            DENIED,
            "rules are generated at migrate, never by serving",
        ),
        (
            "INSERT INTO redaction_stores (table_name, key_columns, key_types, text_columns, text_types)
             VALUES ('users', '{id}', '{uuid}', '{email}', '{text}')",
            DENIED,
            "the stores a redaction may change are fixed by migration",
        ),
        (
            "INSERT INTO redaction_records
                 (table_name, key, ordinal, profile_id, run_id, from_sha256, to_sha256, findings)
             VALUES ('threads', '{}', 1, gen_random_uuid(), gen_random_uuid(),
                     sha256('a'), sha256('b'), '{}')",
            DENIED,
            "only redact_stored() writes a store's redaction record",
        ),
        (
            "SELECT redact_stored('users', '{}', sha256('a'), '{}',
                                  gen_random_uuid(), gen_random_uuid(), '{}')",
            Some("P0001"),
            "the serving role may call redact_stored() (here: not a store)",
        ),
        (
            "UPDATE native_gateway_grants SET claims_digest = claims_digest",
            DENIED,
            "gateway grants are never updated",
        ),
        (
            "SELECT jti FROM native_gateway_grants FOR SHARE",
            DENIED,
            "a row lock needs UPDATE, which the serving role does not hold on grants",
        ),
        (
            "SELECT jti FROM native_gateway_grant_lock(gen_random_uuid(), false)",
            None,
            "the serving role share-locks a grant through native_gateway_grant_lock()",
        ),
        (
            "SELECT jti FROM native_gateway_grant_lock(gen_random_uuid(), true)",
            None,
            "and locks it exclusively there, to revoke it",
        ),
    ] {
        assert_eq!(
            code(&client, sql).await.as_deref(),
            expected,
            "{why}: {sql}"
        );
    }
    // The appended row joined the chain, so the trigger ran with the owner's
    // rights while the session had only the role's.
    let owner = db.connect().await;
    let report = hearth_control::integrity::verify(&owner, None)
        .await
        .unwrap();
    assert!(report.ok() && report.audit_rows == 1, "{report:?}");
}

#[tokio::test]
async fn grants_cover_every_table_and_follow_new_append_only_guards() {
    let db = TestDb::new().await;
    let _ = as_runtime(&db).await;
    let owner = db.connect().await;
    let truncatable: i64 = owner
        .query_one(
            "SELECT count(*) FROM pg_class
              WHERE relnamespace = 'public'::regnamespace AND relkind IN ('r', 'p')
                AND has_table_privilege($1, oid, 'TRUNCATE')",
            &[&RUNTIME_ROLE],
        )
        .await
        .unwrap()
        .get(0);
    assert_eq!(truncatable, 0);
    let unreadable: i64 = owner
        .query_one(
            "SELECT count(*) FROM pg_class
              WHERE relnamespace = 'public'::regnamespace AND relkind IN ('r', 'p')
                AND NOT has_table_privilege($1, oid, 'SELECT')",
            &[&RUNTIME_ROLE],
        )
        .await
        .unwrap()
        .get(0);
    assert_eq!(unreadable, 0, "serving reads every table");
    // A table guarded later loses UPDATE/DELETE at the next migrate.
    owner
        .batch_execute(
            "CREATE TABLE later_ledger (id bigint);
             CREATE TRIGGER later_ledger_append_only BEFORE UPDATE OR DELETE ON later_ledger
                 FOR EACH ROW EXECUTE FUNCTION threads_append_only();",
        )
        .await
        .unwrap();
    assert!(db::apply_runtime_grants(&*owner).await.unwrap());
    let rights: (bool, bool, bool) = {
        let row = owner
            .query_one(
                "SELECT has_table_privilege($1, 'later_ledger', 'INSERT'),
                        has_table_privilege($1, 'later_ledger', 'UPDATE'),
                        has_table_privilege($1, 'later_ledger', 'DELETE')",
                &[&RUNTIME_ROLE],
            )
            .await
            .unwrap();
        (row.get(0), row.get(1), row.get(2))
    };
    assert_eq!(rights, (true, false, false));
}

#[tokio::test]
async fn a_redaction_marker_the_serving_role_sets_opens_no_guard() {
    let db = TestDb::new().await;
    let owner = db.connect().await;
    owner
        .batch_execute(
            "INSERT INTO teams (id, slug, name)
                 VALUES ('00000000-0000-0000-0000-0000000000a1', 'acme', 'Acme');
             INSERT INTO users (id, oidc_issuer, oidc_subject, unix_name, unix_uid)
                 VALUES ('00000000-0000-0000-0000-0000000000b1', 'test', 'keeper', 'keeper', 2000);
             INSERT INTO machine_tasks (machine_id, team_id, title, status, note, closed_at,
                                        created_by_user, closed_by_user)
                 VALUES (gen_random_uuid(), '00000000-0000-0000-0000-0000000000a1',
                         'rotate the key', 'done', 'rotated', clock_timestamp(),
                         '00000000-0000-0000-0000-0000000000b1',
                         '00000000-0000-0000-0000-0000000000b1')",
        )
        .await
        .unwrap();
    let mut owner = owner;
    hearth_control::redaction::rules::install(
        &mut owner,
        &hearth_control::redaction::rules::RuleSet::embedded().unwrap(),
    )
    .await
    .unwrap();
    let draft = hearth_control::redaction::profiles::create_default(
        &mut owner,
        &hearth_control::principal::Principal::LocalAdmin,
    )
    .await
    .unwrap();
    hearth_control::redaction::profiles::publish(
        &mut owner,
        &hearth_control::principal::Principal::LocalAdmin,
        draft.id,
    )
    .await
    .unwrap();
    let client = as_runtime(&db).await;

    // A closed task never changes, marker or not, when serving changes it.
    assert_eq!(
        code(
            &client,
            "SELECT set_config('hearth.redacting', 'machine_tasks', false);
             UPDATE machine_tasks SET title = 'x'"
        )
        .await
        .as_deref(),
        Some("P0001"),
        "setting the marker opens no guard for the serving role"
    );
    // Through redact_stored(), which runs as the owner, it may.
    let row = client
        .query_one(
            "SELECT jsonb_build_object('id', id),
                    sha256(convert_to(jsonb_build_object('title', title, 'detail', detail,
                                                         'note', note)::text, 'UTF8'))
               FROM machine_tasks",
            &[],
        )
        .await
        .unwrap();
    let (key, digest): (serde_json::Value, Vec<u8>) = (row.get(0), row.get(1));
    let content =
        serde_json::json!({"title": "rotate the [REDACTED:x]", "detail": "", "note": "rotated"});
    let outcome: String = client
        .query_one(
            "SELECT redact_stored('machine_tasks', $1, $2, $3, $4, gen_random_uuid(), '{}')",
            &[&key, &digest, &content, &draft.id],
        )
        .await
        .unwrap()
        .get(0);
    assert_eq!(outcome, "applied");
    let title: String = owner
        .query_one("SELECT title FROM machine_tasks", &[])
        .await
        .unwrap()
        .get(0);
    assert_eq!(title, "rotate the [REDACTED:x]");
}

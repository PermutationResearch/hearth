use crate::common;

use common::TestDb;
use hearth_control::db::{MIGRATIONS, Migration, migrate, migrate_with};
use uuid::Uuid;

/// Tests copy a migrated template, and a cached one must match every migration
/// it was built from, not only the last.
#[tokio::test]
async fn an_edited_earlier_migration_is_not_served_from_a_cached_template() {
    let cut = |first| {
        [
            Migration {
                version: 1,
                name: "first",
                sql: first,
            },
            Migration {
                version: 2,
                name: "second",
                sql: "CREATE TABLE unchanged (id integer)",
            },
        ]
    };
    TestDb::with_migrations(&cut("CREATE TABLE before_edit (id integer)")).await;
    let db = TestDb::with_migrations(&cut("CREATE TABLE after_edit (id integer)")).await;
    let edited: bool = db
        .connect()
        .await
        .query_one("SELECT to_regclass('after_edit') IS NOT NULL", &[])
        .await
        .unwrap()
        .get(0);
    assert!(edited, "the copy has the schema from before the edit");
}

/// A template that never finished migrating is not kept for the next test.
#[tokio::test]
async fn a_template_that_failed_to_migrate_is_not_reused() {
    for attempt in ["first", "second"] {
        let copy = tokio::spawn(async {
            TestDb::with_migrations(&[Migration {
                version: 1,
                name: "broken",
                sql: "this is not SQL",
            }])
            .await
        });
        assert!(
            copy.await.is_err(),
            "the {attempt} attempt got a database that was never migrated"
        );
    }
}

#[tokio::test]
async fn comparison_migration_preserves_existing_gateway_budgets() {
    let before: Vec<Migration> = MIGRATIONS
        .iter()
        .filter(|m| m.version < 98)
        .map(|m| Migration {
            version: m.version,
            name: m.name,
            sql: m.sql,
        })
        .collect();
    let db = TestDb::with_migrations(&before).await;
    let mut client = db.connect().await;
    let team = Uuid::new_v4();
    client
        .execute(
            "INSERT INTO teams(id,slug,name) VALUES($1,'comparison-upgrade','Comparison upgrade')",
            &[&team],
        )
        .await
        .unwrap();
    client
        .execute(
            "INSERT INTO gateway_budgets(team_id,person_id,limit_micros) VALUES($1,NULL,12345)",
            &[&team],
        )
        .await
        .unwrap();
    assert_eq!(migrate(&mut client).await.unwrap(), vec![98, 99]);
    let limit: i64 = client
        .query_one(
            "SELECT limit_micros FROM gateway_budgets WHERE team_id=$1 AND person_id IS NULL",
            &[&team],
        )
        .await
        .unwrap()
        .get(0);
    assert_eq!(limit, 12345);
    let baselines: i64 = client
        .query_one("SELECT count(*) FROM gateway_unpriced_baselines", &[])
        .await
        .unwrap()
        .get(0);
    assert_eq!(
        baselines, 0,
        "migration must not establish a baseline without owner consent"
    );
    let exists: bool = client
        .query_one(
            "SELECT to_regclass('comparison_reservations') IS NOT NULL",
            &[],
        )
        .await
        .unwrap()
        .get(0);
    assert!(
        exists,
        "comparison reservation table must exist after upgrade"
    );
}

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

#[tokio::test]
async fn people_accounts_migration_preserves_removed_records() {
    let db = TestDb::with_migrations(&MIGRATIONS[..14]).await;
    let client = db.connect().await;
    let user = Uuid::new_v4();
    let team = Uuid::new_v4();
    let removed_teammate = Uuid::new_v4();
    let active_teammate = Uuid::new_v4();
    let removed_routine = Uuid::new_v4();
    let active_routine = Uuid::new_v4();
    client
        .execute(
            "INSERT INTO users (id, oidc_issuer, oidc_subject) VALUES ($1, 'test', 'migration')",
            &[&user],
        )
        .await
        .unwrap();
    client
        .execute(
            "INSERT INTO teams (id, slug, name) VALUES ($1, 'migration', 'Migration')",
            &[&team],
        )
        .await
        .unwrap();
    for (id, removed) in [(removed_teammate, true), (active_teammate, false)] {
        client
            .execute(
                "INSERT INTO teammates (id, team_id, handle, name, machine_id, brief, mode, workdir,
                    token_budget, created_by, removed_at, removed_by)
                 VALUES ($1, $2, $3, 'Name', $1, 'brief', 'ask', '/root', 100, $4,
                    CASE WHEN $5 THEN now() END, CASE WHEN $5 THEN $4::uuid END)",
                &[&id, &team, &format!("m{}", &id.simple().to_string()[..8]), &user, &removed],
            )
            .await
            .unwrap();
    }
    for (id, removed) in [(removed_routine, true), (active_routine, false)] {
        client
            .execute(
                "INSERT INTO routines (id, team_id, machine_id, name, schedule, time_zone, message,
                    mode, workdir, token_budget, runs_as, created_by, removed_at, removed_by)
                 VALUES ($1, $2, $1, 'Name', '* * * * *', 'UTC', 'message', 'ask', '/root', 100,
                    $3, $3, CASE WHEN $4 THEN now() END, CASE WHEN $4 THEN $3::uuid END)",
                &[&id, &team, &user, &removed],
            )
            .await
            .unwrap();
    }
    drop(client);
    let mut client = db.connect().await;
    hearth_control::db::migrate(&mut client).await.unwrap();
    for (table, removed, active) in [
        ("teammates", removed_teammate, active_teammate),
        ("routines", removed_routine, active_routine),
    ] {
        let removed_workdir: String = client
            .query_one(
                &format!("SELECT workdir FROM {table} WHERE id = $1"),
                &[&removed],
            )
            .await
            .unwrap()
            .get(0);
        let active_workdir: String = client
            .query_one(
                &format!("SELECT workdir FROM {table} WHERE id = $1"),
                &[&active],
            )
            .await
            .unwrap()
            .get(0);
        assert_eq!(removed_workdir, "/root");
        assert_eq!(active_workdir, "~");
    }
    drop(client);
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

#[tokio::test]
async fn legacy_root_threads_are_classified_without_rewriting_their_workspace_or_history() {
    let db = TestDb::with_migrations(&MIGRATIONS[..15]).await;
    let mut client = db.connect().await;
    let user = Uuid::new_v4();
    let team = Uuid::new_v4();
    client
        .execute(
            "INSERT INTO users (id, oidc_issuer, oidc_subject) VALUES ($1, 'test', 'legacy')",
            &[&user],
        )
        .await
        .unwrap();
    client
        .execute(
            "INSERT INTO teams (id, slug, name) VALUES ($1, 'legacy', 'Legacy')",
            &[&team],
        )
        .await
        .unwrap();
    let mut before = Vec::new();
    for workdir in [
        "/root",
        "/root/project",
        "/root/",
        "/rooted",
        "/srv/project",
        "/home/alice",
    ] {
        let id = Uuid::new_v4();
        client.execute(
            "INSERT INTO threads (id, team_id, machine_id, started_by, title, model, profile_digest, workdir)
             VALUES ($1, $2, $1, $3, 'old thread', 'chat', 'original profile', $4)",
            &[&id, &team, &user, &workdir],
        ).await.unwrap();
        client
            .execute(
                "INSERT INTO thread_memory_log (thread_id, seq, kind, text, at)
             VALUES ($1, 0, 'user', 'original memory', 123)",
                &[&id],
            )
            .await
            .unwrap();
        client
            .execute(
                "INSERT INTO machine_event_counters (machine_id, seq) VALUES ($1, 1)",
                &[&id],
            )
            .await
            .unwrap();
        client.execute(
            "INSERT INTO thread_events (thread_id, seq, machine_id, machine_seq, actor_kind, kind, payload)
             VALUES ($1, 1, $1, 1, 'system', 'thread.created', jsonb_build_object('workdir', $2::text))",
            &[&id, &workdir],
        ).await.unwrap();
        let snapshot: serde_json::Value = client
            .query_one("SELECT to_jsonb(t) FROM threads t WHERE id = $1", &[&id])
            .await
            .unwrap()
            .get(0);
        before.push((id, workdir, snapshot));
    }
    assert_eq!(
        migrate(&mut client).await.unwrap(),
        MIGRATIONS
            .iter()
            .filter(|m| m.version >= 16)
            .map(|m| m.version)
            .collect::<Vec<_>>()
    );
    for (id, workdir, snapshot) in before {
        let row = client.query_one(
            "SELECT to_jsonb(t) - ARRAY['requires_workspace_migration', 'requires_verify_review', 'provider', 'provider_binding', 'predecessor_thread_id', 'loop_id', 'loop_iteration', 'repo_id'], requires_workspace_migration,
                (SELECT text FROM thread_memory_log WHERE thread_id = t.id),
                (SELECT payload->>'workdir' FROM thread_events WHERE thread_id = t.id), provider, provider_binding,
                predecessor_thread_id, loop_id, repo_id
             FROM threads t WHERE id = $1", &[&id],
        ).await.unwrap();
        assert_eq!(row.get::<_, serde_json::Value>(0), snapshot);
        assert_eq!(
            row.get::<_, Option<Uuid>>(8),
            None,
            "legacy threads have no inferred repository"
        );
        assert_eq!(
            row.get::<_, bool>(1),
            workdir == "/root" || workdir.starts_with("/root/")
        );
        assert_eq!(row.get::<_, String>(2), "original memory");
        assert_eq!(row.get::<_, String>(3), workdir);
        assert_eq!(row.get::<_, String>(4), "builtin");
        assert_eq!(
            row.get::<_, serde_json::Value>(5),
            serde_json::json!({"version":0,"provider":"builtin","legacy":true}),
            "old history is explicitly labeled, without invented descriptor evidence"
        );
        assert_eq!(
            row.get::<_, Option<Uuid>>(6),
            None,
            "no old thread became a successor"
        );
        assert_eq!(
            row.get::<_, Option<Uuid>>(7),
            None,
            "no old thread became a loop's iteration"
        );
    }
    // An explicit root directory chosen after cutover is not a legacy thread.
    let id = Uuid::new_v4();
    let row = client.query_one(
        "INSERT INTO threads (id, team_id, machine_id, started_by, title, model, profile_digest, workdir)
         VALUES ($1, $2, $1, $3, 'new thread', 'chat', 'new', '/root/project')
         RETURNING requires_workspace_migration", &[&id, &team, &user],
    ).await.unwrap();
    assert!(!row.get::<_, bool>(0));
    assert!(migrate(&mut client).await.unwrap().is_empty());
    drop(client);
    db.drop_db().await;
}

#[tokio::test]
async fn legacy_verify_cutover_preserves_commands_and_skips_removed_definitions() {
    let db = TestDb::with_migrations(&MIGRATIONS[..16]).await;
    let mut client = db.connect().await;
    let user = Uuid::new_v4();
    let team = Uuid::new_v4();
    client
        .execute(
            "INSERT INTO users (id, oidc_issuer, oidc_subject) VALUES ($1, 'test', 'verify')",
            &[&user],
        )
        .await
        .unwrap();
    client
        .execute(
            "INSERT INTO teams (id, slug, name) VALUES ($1, 'verify', 'Verify')",
            &[&team],
        )
        .await
        .unwrap();
    let mut records = Vec::new();
    for removed in [false, true] {
        let id = Uuid::new_v4();
        client.execute(
            "INSERT INTO teammates (id, team_id, machine_id, handle, name, brief, mode, workdir,
                 verify, token_budget, created_by, removed_at, removed_by)
             VALUES ($1, $2, $1, 'reviewer', 'Reviewer', 'brief', 'auto', '~', 'original-check', 1000, $3,
                 CASE WHEN $4 THEN clock_timestamp() END, CASE WHEN $4 THEN $3::uuid END)",
            &[&id, &team, &user, &removed],
        ).await.unwrap();
        client.execute(
            "INSERT INTO threads (id, team_id, machine_id, started_by, title, model, profile_digest,
                 workdir, verify, teammate_id)
             VALUES ($1, $2, $1, $3, 'legacy', 'chat', 'original-profile', '/home/verify', 'original-check', $1)",
            &[&id, &team, &user],
        ).await.unwrap();
        client.execute(
            "INSERT INTO routines (id, team_id, machine_id, name, schedule, time_zone, message, mode,
                 workdir, verify, token_budget, runs_as, created_by, teammate_id, enabled, removed_at, removed_by)
             VALUES ($1, $2, $1, 'legacy', '@daily', 'UTC', 'work', 'auto', '~', 'original-check',
                 1000, $3, $3, $1, NOT $4, CASE WHEN $4 THEN clock_timestamp() END, CASE WHEN $4 THEN $3::uuid END)",
            &[&id, &team, &user, &removed],
        ).await.unwrap();
        records.push((id, removed));
    }
    assert_eq!(
        migrate(&mut client).await.unwrap(),
        MIGRATIONS
            .iter()
            .filter(|m| m.version >= 17)
            .map(|m| m.version)
            .collect::<Vec<_>>()
    );
    for (id, removed) in records {
        for table in ["teammates", "routines", "threads"] {
            let row = client
                .query_one(
                    &format!("SELECT verify, requires_verify_review FROM {table} WHERE id = $1"),
                    &[&id],
                )
                .await
                .unwrap();
            assert_eq!(row.get::<_, String>(0), "original-check");
            assert_eq!(row.get::<_, bool>(1), table == "threads" || !removed);
        }
        let row = client
            .query_one(
                "SELECT enabled, next_due_at IS NULL FROM routines WHERE id = $1",
                &[&id],
            )
            .await
            .unwrap();
        assert!(!row.get::<_, bool>(0));
        assert!(row.get::<_, bool>(1));
    }
    assert!(migrate(&mut client).await.unwrap().is_empty());
    drop(client);
    db.drop_db().await;
}

#[tokio::test]
async fn verified_email_upgrade_preserves_identity_grants_and_sessions() {
    use common::harness::{CLI_REDIRECT, CLI_VERIFIER, loopback_code};
    use common::idp::{FakeIdp, ISSUER, Signer, claims, sign};
    use hearth_control::Error;
    use hearth_control::auth::{Auth, Finished, SessionKind};
    use hearth_control::secret::{pkce_challenge, sha256_hex};
    use hearth_control::service::Control;

    let db = TestDb::with_migrations(&MIGRATIONS[..22]).await;
    let mut client = db.connect().await;
    let user = Uuid::new_v4();
    let team = Uuid::new_v4();
    let host = Uuid::new_v4();
    let machine = Uuid::new_v4();
    let session = Uuid::new_v4();
    let token = "historical-upgrade-session";
    client
        .execute(
            "INSERT INTO users (id, oidc_issuer, oidc_subject, email, unix_name, unix_uid)
         VALUES ($1, $2, 'upgrade-person', 'upgrade-person@example.test', 'upgrade', 2042)",
            &[&user, &ISSUER],
        )
        .await
        .unwrap();
    client
        .execute(
            "INSERT INTO teams (id, slug, name) VALUES ($1, 'upgrade', 'Upgrade')",
            &[&team],
        )
        .await
        .unwrap();
    client.execute(
        "INSERT INTO hosts (id, name, ssh_user, ssh_address, ssh_port, ssh_host_key, region, arch)
         VALUES ($1, 'upgrade', 'root', '127.0.0.1', 22, 'test-key', 'local', 'aarch64')",
        &[&host],
    ).await.unwrap();
    client.execute(
        "INSERT INTO machines (id, team_id, name, host_id, host_machine_name, image, vcpus, mem_mib, state)
         VALUES ($1, $2, 'upgrade', $3, 'm-012345abcdef', 'test', 1, 512, 'stopped')",
        &[&machine, &team, &host],
    ).await.unwrap();
    client
        .execute(
            "INSERT INTO machine_grants (machine_id, user_id, role) VALUES ($1, $2, 'editor')",
            &[&machine, &user],
        )
        .await
        .unwrap();
    client
        .execute(
            "INSERT INTO sessions (id, user_id, token_sha256, expires_at)
         VALUES ($1, $2, $3, clock_timestamp() + interval '1 hour')",
            &[&session, &user, &sha256_hex(token)],
        )
        .await
        .unwrap();

    // Every migration from 23 on applies, in order.
    let later: Vec<i32> = MIGRATIONS[22..].iter().map(|m| m.version).collect();
    assert_eq!(later.first(), Some(&23));
    assert_eq!(migrate(&mut client).await.unwrap(), later);
    let auth = Auth::new(db.pool.clone(), FakeIdp::new(), ISSUER, vec![], 12);
    let control = Control::new(db.pool.clone(), common::FakeRpc::new());
    let me = auth.me(token, SessionKind::Cli).await.unwrap();
    assert_eq!(me.id, user, "the existing subject session stays valid");
    assert!(
        me.email.is_none(),
        "upgrade must not infer historical verification"
    );
    assert!(matches!(
        control.user_by_email("upgrade-person@example.test").await,
        Err(Error::NotFound(_))
    ));

    auth.start_login(
        CLI_REDIRECT,
        "cli-state-1",
        &pkce_challenge(CLI_VERIFIER),
        "S256",
    )
    .await
    .unwrap();
    let (state, nonce, _) = auth.provider.last_authorize();
    auth.provider.issue(
        "upgrade-code",
        sign(&claims("upgrade-person", &nonce), Signer::Provider),
    );
    let Finished::Cli { redirect } = auth
        .finish_login(&state, "upgrade-code", None, None)
        .await
        .unwrap()
    else {
        panic!("a CLI login must return its one-time loopback code");
    };
    let restored = auth
        .redeem(&loopback_code(&redirect), CLI_VERIFIER, None)
        .await
        .unwrap();
    assert_eq!(
        restored.user_id, user,
        "verified login preserves the durable identity"
    );
    assert_eq!(
        control
            .user_by_email("upgrade-person@example.test")
            .await
            .unwrap(),
        user
    );
    assert_eq!(
        auth.me(token, SessionKind::Cli)
            .await
            .unwrap()
            .email
            .as_deref(),
        Some("upgrade-person@example.test")
    );

    let row = client
        .query_one(
            "SELECT u.unix_name, u.unix_uid, g.role, s.id, s.revoked_at IS NULL
         FROM users u JOIN machine_grants g ON g.user_id = u.id
         JOIN sessions s ON s.user_id = u.id
         WHERE u.id = $1 AND g.machine_id = $2 AND s.id = $3",
            &[&user, &machine, &session],
        )
        .await
        .unwrap();
    assert_eq!(row.get::<_, String>(0), "upgrade");
    assert_eq!(row.get::<_, i32>(1), 2042);
    assert_eq!(
        row.get::<_, String>(2),
        "editor",
        "historical grants are retained for operator review"
    );
    assert_eq!(row.get::<_, Uuid>(3), session);
    assert!(row.get::<_, bool>(4));
    assert!(migrate(&mut client).await.unwrap().is_empty());
    drop(client);
    db.drop_db().await;
}

#[tokio::test]
async fn privilege_cutover_quarantines_all_written_legacy_accounts_and_historical_grants() {
    let before = MIGRATIONS
        .iter()
        .position(|migration| migration.version == 51)
        .unwrap();
    let db = TestDb::with_migrations(&MIGRATIONS[..before]).await;
    let mut c = db.connect().await;
    let (team, host, machine) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
    c.execute(
        "INSERT INTO teams(id,slug,name) VALUES($1,'cutover','Cutover')",
        &[&team],
    )
    .await
    .unwrap();
    c.execute(
        "INSERT INTO hosts(id,name,ssh_user,ssh_address,ssh_port,ssh_host_key,region,arch)
               VALUES($1,'host','operator','localhost',22,'fixture','test','aarch64')",
        &[&host],
    )
    .await
    .unwrap();
    c.execute(
        "INSERT INTO machines(id,team_id,name,host_id,host_machine_name,image,vcpus,mem_mib,state)
               VALUES($1,$2,'dev',$3,'m-0123456789ab','ubuntu',1,512,'running')",
        &[&machine, &team, &host],
    )
    .await
    .unwrap();
    let users = [
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
    ];
    for (index, person) in users.iter().enumerate() {
        c.execute(
            "INSERT INTO users(id,oidc_issuer,oidc_subject) VALUES($1,'test',$2)",
            &[person, &format!("person-{index}")],
        )
        .await
        .unwrap();
        // Written grants, written revocations, and written accounts with no
        // sudo history all lack policy receipts. Historical unwritten grants
        // are quarantined too; only untouched, never-written rows stay eligible.
        c.execute(
            "INSERT INTO machine_accounts(machine_id,user_id,sudo,sudo_changed_at,last_written_at)
                   VALUES($1,$2,$3,CASE WHEN $4 THEN clock_timestamp() END,
                          CASE WHEN $5 THEN clock_timestamp() END)",
            &[
                &machine,
                person,
                &(index == 0),
                &(index < 2 || index == 3),
                &(index < 3),
            ],
        )
        .await
        .unwrap();
    }
    migrate(&mut c).await.unwrap();
    for (index, person) in users.iter().enumerate() {
        let row = c
            .query_one(
                "SELECT reprovision_required, locked_at IS NOT NULL, last_written_at IS NULL
                                FROM machine_accounts WHERE machine_id=$1 AND user_id=$2",
                &[&machine, person],
            )
            .await
            .unwrap();
        assert_eq!(
            (
                row.get::<_, bool>(0),
                row.get::<_, bool>(1),
                row.get::<_, bool>(2)
            ),
            if index < 4 {
                (true, true, true)
            } else {
                (false, false, true)
            }
        );
    }
    assert!(
        !hearth_control::people::has_live_account(
            &*db.pool.get().await.unwrap(),
            machine,
            users[2]
        )
        .await
        .unwrap(),
        "even a written account with no sudo history cannot establish unprivileged-v1 authority"
    );
    let old_columns: i64 = c.query_one(
        "SELECT count(*) FROM information_schema.columns WHERE table_schema='public' AND table_name='machine_accounts'
          AND column_name IN ('sudo','sudo_changed_at','sudo_changed_by')", &[],
    ).await.unwrap().get(0);
    assert_eq!(old_columns, 0);
    // An ordinary account-write acknowledgement never releases a migrated flag.
    hearth_control::people::written(&*db.pool.get().await.unwrap(), machine, &users)
        .await
        .unwrap();
    let quarantined: i64 = c
        .query_one(
            "SELECT count(*) FROM machine_accounts WHERE machine_id=$1 AND reprovision_required",
            &[&machine],
        )
        .await
        .unwrap()
        .get(0);
    assert_eq!(quarantined, 4);
}

#[tokio::test]
async fn upgrade_keeps_interrupted_starts_uncertain() {
    let before = MIGRATIONS.iter().position(|m| m.version == 79).unwrap();
    let db = TestDb::with_migrations(&MIGRATIONS[..before]).await;
    let mut client = db.connect().await;
    let (user, team, machine, mate, routine) = (
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
    );
    client
        .execute(
            "INSERT INTO users(id, oidc_issuer, oidc_subject) VALUES ($1, 'test', 'queue-upgrade')",
            &[&user],
        )
        .await
        .unwrap();
    client
        .execute(
            "INSERT INTO teams(id, slug, name) VALUES ($1, 'queue-upgrade', 'Queue upgrade')",
            &[&team],
        )
        .await
        .unwrap();
    client.execute("INSERT INTO teammates(id, team_id, handle, name, machine_id, brief, mode, workdir, token_budget, created_by) VALUES ($1, $2, 'mate', 'Mate', $3, 'brief', 'ask', '~', 100, $4)", &[&mate, &team, &machine, &user]).await.unwrap();
    client.execute("INSERT INTO routines(id, team_id, machine_id, name, schedule, time_zone, message, mode, workdir, token_budget, runs_as, created_by) VALUES ($1, $2, $3, 'routine', '@daily', 'UTC', 'work', 'ask', '~', 100, $4, $4)", &[&routine, &team, &machine, &user]).await.unwrap();
    client.execute("INSERT INTO teammate_asks(teammate_id, asked_by, message, state, started_at) VALUES ($1, $2, 'work', 'starting', now())", &[&mate, &user]).await.unwrap();
    client
        .execute(
            "INSERT INTO routine_firings(routine_id, due_at) VALUES ($1, now())",
            &[&routine],
        )
        .await
        .unwrap();
    migrate_with(&mut client, MIGRATIONS).await.unwrap();
    let ask: String = client
        .query_one(
            "SELECT state FROM teammate_asks WHERE teammate_id = $1",
            &[&mate],
        )
        .await
        .unwrap()
        .get(0);
    let firing: Option<String> = client
        .query_one(
            "SELECT outcome FROM routine_firings WHERE routine_id = $1",
            &[&routine],
        )
        .await
        .unwrap()
        .get(0);
    assert_eq!(ask, "uncertain", "a pre-upgrade start must not be reissued");
    assert_eq!(
        firing.as_deref(),
        Some("uncertain"),
        "a pre-upgrade firing needs reconciliation"
    );
    drop(client);
    db.drop_db().await;
}

//! Historical redaction, slice 4 (docs/plans/historical-redaction.md): runs
//! of a profile, cut into shards that leased workers do. A run redacts
//! everything stored and then what was written meanwhile; a crash at each
//! step is recovered without an item written twice; a pause, a cancel or a
//! retired profile stops a batch already claimed; a thread that is busy is
//! left for a sweep. Real thread runner, PostgreSQL and SSH tools.
//!
//! Secrets are generated at run time, so no scanner sees a credential-shaped
//! literal in the source, and no assertion prints one.
use crate::common;

use std::time::Duration;

use axum::http::StatusCode;
use common::agent::{World, world};
use hearth_control::Error;
use hearth_control::principal::Principal;
use hearth_control::redaction::profiles;
use hearth_control::redaction::rules::{RuleSet, install};
use hearth_control::redaction::runs::{self, Crash, Runner, Settings, Tick, Worked};
use hearth_control::redaction::stores::STORES;
use hearth_testmodel::Reply;
use serde_json::json;
use uuid::Uuid;

const LEASE: Duration = Duration::from_secs(30);
const ADMIN: Principal = Principal::LocalAdmin;

/// `len` characters of `alphabet`, pseudo-random but the same every run.
fn noise(seed: u64, len: usize, alphabet: &str) -> String {
    let chars: Vec<char> = alphabet.chars().collect();
    let mut state = seed
        .wrapping_mul(6364136223846793005)
        .wrapping_add(1442695040888963407);
    (0..len)
        .map(|_| {
            state = state
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            chars[((state >> 33) as usize) % chars.len()]
        })
        .collect()
}

fn aws(seed: u64) -> String {
    format!(
        "AKIA{}",
        noise(seed, 16, "ABCDEFGHIJKLMNOPQRSTUVWXYZ234567")
    )
}

/// A worker of its own, as another control plane would run one.
fn runner(w: &World, name: &str) -> Runner {
    Runner::new(
        w.h.db.pool.clone(),
        format!("control-{name}:redaction"),
        Settings {
            batch: 2,
            shard_threads: 1,
            ..Settings::default()
        },
    )
}

/// The default profile, published: publishing queues its run. Returns the
/// profile and the run.
async fn publish(w: &World) -> (Uuid, Uuid) {
    let mut client = w.h.db.connect().await;
    install(&mut client, &RuleSet::embedded().unwrap())
        .await
        .unwrap();
    let draft = profiles::create_default(&mut client, &ADMIN).await.unwrap();
    profiles::publish(&mut client, &ADMIN, draft.id)
        .await
        .unwrap();
    let run: Uuid = client
        .query_one(
            "SELECT id FROM redaction_runs WHERE profile_id = $1",
            &[&draft.id],
        )
        .await
        .unwrap()
        .get(0);
    (draft.id, run)
}

/// A settled thread that said `key` in its message, a command, the
/// command's output and its answer.
async fn said(w: &World, key: &str) -> String {
    let id = w
        .start(&format!("deploy with {key}"), json!({"mode": "auto"}))
        .await;
    let thread = w.settled(&id).await;
    assert_eq!(thread["state"], "idle", "{thread}");
    id
}

fn replies(key: &str) -> Vec<Reply> {
    vec![
        Reply::tool(
            "b1",
            "bash",
            json!({"command": format!("printf '%s' {key}")}),
        ),
        Reply::text(format!("done; the key was {key}")),
    ]
}

/// The tables (the journal, every store, the audit log) with a row whose
/// text holds `needle`, in any case. Only names: never the text.
async fn holding(w: &World, needle: &str) -> Vec<String> {
    let client = w.h.db.connect().await;
    let mut tables = vec![
        ("thread_events".to_owned(), "payload::text".to_owned()),
        ("audit_events".to_owned(), "detail::text".to_owned()),
    ];
    for store in STORES {
        let columns: Vec<String> = store
            .columns
            .iter()
            .map(|c| format!("'{0}', {0}", c.name))
            .collect();
        tables.push((
            store.table.to_owned(),
            format!("jsonb_build_object({})::text", columns.join(", ")),
        ));
    }
    let mut found = Vec::new();
    for (table, text) in tables {
        let n: i64 = client
            .query_one(
                &format!("SELECT count(*) FROM {table} WHERE {text} ILIKE '%' || $1 || '%'"),
                &[&needle],
            )
            .await
            .unwrap()
            .get(0);
        if n > 0 {
            found.push(table);
        }
    }
    found
}

/// What the shards' failed batches said.
async fn shard_errors(w: &World) -> Vec<String> {
    let client = w.h.db.connect().await;
    client
        .query(
            "SELECT error FROM redaction_shards WHERE error IS NOT NULL",
            &[],
        )
        .await
        .unwrap()
        .iter()
        .map(|r| r.get(0))
        .collect()
}

async fn state(w: &World, run: Uuid) -> (String, i16) {
    let client = w.h.db.connect().await;
    let row = client
        .query_one(
            "SELECT state, pass FROM redaction_runs WHERE id = $1",
            &[&run],
        )
        .await
        .unwrap();
    let errors = shard_errors(w).await;
    assert!(errors.is_empty(), "failed batches: {errors:?}");
    (row.get(0), row.get(1))
}

/// Every item written at most once: no redaction of one item followed by
/// another of the same item.
async fn each_item_once(w: &World) -> i64 {
    let client = w.h.db.connect().await;
    let twice: i64 = client
        .query_one(
            "SELECT (SELECT count(*) FROM thread_event_redactions WHERE ordinal > 1)
                  + (SELECT count(*) FROM redaction_records WHERE ordinal > 1)",
            &[],
        )
        .await
        .unwrap()
        .get(0);
    assert_eq!(twice, 0, "an item was redacted twice");
    client
        .query_one(
            "SELECT (SELECT count(*) FROM thread_event_redactions)
                  + (SELECT count(*) FROM redaction_records)",
            &[],
        )
        .await
        .unwrap()
        .get(0)
}

/// As if the worker holding them died: every lease has run out.
async fn expire_leases(w: &World) {
    w.h.db
        .connect()
        .await
        .execute(
            "UPDATE redaction_shards SET lease_expires_at = clock_timestamp() - interval '1 second'
              WHERE state = 'running'",
            &[],
        )
        .await
        .unwrap();
}

async fn memory_ok(w: &World, id: &str) {
    let check =
        w.h.app
            .threads
            .check_memory(id.parse().unwrap())
            .await
            .unwrap();
    assert!(
        check.ok(),
        "memory no longer matches its journal: {check:?}"
    );
}

#[tokio::test]
async fn a_run_redacts_everything_then_what_was_written_during_it() {
    let (key, later) = (aws(1), aws(2));
    let mut chat = replies(&key);
    chat.extend(replies(&later));
    let w = world(chat, LEASE).await;
    let first = said(&w, &key).await;
    let (_, run) = publish(&w).await;
    let a = runner(&w, "a");

    // The run starts: its mark is now. A thread written after the mark is
    // the catch-up's.
    assert_eq!(a.tick().await.unwrap(), Tick::Started(run));
    let second = said(&w, &later).await;
    a.drain_for_tests().await.unwrap();

    assert_eq!(state(&w, run).await, ("completed".to_owned(), 2));
    for secret in [&key, &later] {
        assert_eq!(
            holding(&w, secret).await,
            Vec::<String>::new(),
            "a secret is left"
        );
    }
    memory_ok(&w, &first).await;
    memory_ok(&w, &second).await;

    let client = w.h.db.connect().await;
    let caught: i64 = client
        .query_one(
            "SELECT coalesce(sum((counts -> 'tables' -> 'thread_events' ->> 'redacted')::bigint), 0)::bigint
               FROM redaction_shards WHERE run_id = $1 AND pass = 2",
            &[&run],
        )
        .await
        .unwrap()
        .get(0);
    assert!(caught > 0, "the catch-up redacted the later thread");
    let detail = runs::detail(&client, &ADMIN, run).await.unwrap();
    assert!(detail.run.counts.redacted() > 0, "{:?}", detail.run.counts);
    assert!(detail.run.finished_lsn.is_some(), "where the WAL stood");
    assert_eq!(detail.run.shards.total, detail.run.shards.completed);
    let actions: Vec<String> = client
        .query(
            "SELECT action FROM audit_events WHERE action LIKE 'redaction.run.%' ORDER BY chain_seq",
            &[],
        )
        .await
        .unwrap()
        .iter()
        .map(|r| r.get(0))
        .collect();
    assert_eq!(
        actions,
        [
            "redaction.run.requested",
            "redaction.run.started",
            "redaction.run.completed"
        ]
    );
    each_item_once(&w).await;
}

#[tokio::test]
async fn expired_redaction_claim_is_uncertain_and_never_replayed() {
    let key = aws(4);
    let w = world(replies(&key), LEASE).await;
    said(&w, &key).await;
    let (_, run) = publish(&w).await;
    let a = runner(&w, "a").crash_at(Crash::AfterBatch);
    a.start_queued().await.unwrap();
    let claim = a.claim().await.unwrap().expect("a shard");
    assert!(
        a.work(&claim).await.is_err(),
        "the worker stopped after writes"
    );
    let written = each_item_once(&w).await;
    assert!(written > 0, "the batch wrote before the crash");
    expire_leases(&w).await;
    let b = runner(&w, "b");
    b.drain_for_tests().await.unwrap();
    let db = w.h.db.connect().await;
    let shard: String = db
        .query_one(
            "SELECT state FROM redaction_shards WHERE run_id = $1 AND pass = $2 AND idx = $3",
            &[&run, &claim.pass, &claim.idx],
        )
        .await
        .unwrap()
        .get(0);
    assert_eq!(shard, "uncertain", "expired work must remain visible");
    let (denied, _) = w.call(&w.bob, "POST", "/api/v1/job-reconciliations", Some(json!({"job":{"type":"redaction_shard", "run_id":run, "pass":claim.pass, "idx":claim.idx}, "disposition":"partially_completed", "evidence":"Inspected the batch writes."}))).await;
    assert_eq!(
        denied,
        StatusCode::FORBIDDEN,
        "only an instance administrator may reconcile redaction"
    );
    let (status, body) = w.call(&w.admin, "POST", "/api/v1/job-reconciliations", Some(json!({"job":{"type":"redaction_shard", "run_id":run, "pass":claim.pass, "idx":claim.idx}, "disposition":"partially_completed", "evidence":"Inspected the batch writes."}))).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let path = format!(
        "/api/v1/job-reconciliations?job_type=redaction_shard&job_key={run}:{}:{}",
        claim.pass, claim.idx
    );
    let (status, finding) = w.call(&w.admin, "GET", &path, None).await;
    assert_eq!(status, StatusCode::OK, "{finding}");
    assert_eq!(finding["evidence"], "Inspected the batch writes.");
    assert_eq!(
        w.call(&w.bob, "GET", &path, None).await.0,
        StatusCode::FORBIDDEN
    );

    runner(&w, "c").drain_for_tests().await.unwrap();
    assert_eq!(each_item_once(&w).await, written, "the batch was replayed");
}

#[tokio::test]
async fn a_crashed_deferred_sweep_is_uncertain_and_not_replayed() {
    let key = aws(15);
    let w = world(replies(&key), LEASE).await;
    let (_, run) = publish(&w).await;
    let worker = runner(&w, "a");
    worker.drain_for_tests().await.unwrap();
    let thread: Uuid = said(&w, &key).await.parse().unwrap();
    let db = w.h.db.connect().await;
    db.execute(
        "INSERT INTO redaction_deferred (run_id, thread_id) VALUES ($1, $2)",
        &[&run, &thread],
    )
    .await
    .unwrap();
    let stopped = runner(&w, "a").crash_at(Crash::AfterBatch);
    assert!(
        stopped.sweep().await.is_err(),
        "sweep stopped after writing"
    );
    let before = each_item_once(&w).await;
    assert!(before > 0, "sweep wrote before it stopped");
    db.execute("UPDATE redaction_deferred SET sweep_started_at = clock_timestamp() - interval '1 hour' WHERE run_id = $1 AND thread_id = $2", &[&run, &thread]).await.unwrap();
    runner(&w, "b").sweep().await.unwrap();
    let detail = runs::detail(&db, &ADMIN, run).await.unwrap();
    assert_eq!(detail.deferred_threads[0].state, "uncertain");
    assert_eq!(
        detail.run.deferred, 1,
        "the interrupted sweep must not be marked complete by replay"
    );
    let (status, body) = w.call(&w.admin, "POST", "/api/v1/job-reconciliations", Some(json!({"job":{"type":"redaction_sweep", "run_id":run, "thread_id":thread}, "disposition":"partially_completed", "evidence":"Inspected the sweep writes."}))).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    runner(&w, "c").sweep().await.unwrap();
    assert_eq!(each_item_once(&w).await, before);
}

#[tokio::test]
async fn a_pause_stops_a_batch_already_claimed_and_a_resume_finishes_it() {
    let key = aws(5);
    let w = world(replies(&key), LEASE).await;
    said(&w, &key).await;
    let (_, run) = publish(&w).await;
    let a = runner(&w, "a");
    a.start_queued().await.unwrap();
    let claim = a.claim().await.unwrap().expect("a shard");
    let mut client = w.h.db.connect().await;
    runs::pause(&mut client, &ADMIN, run).await.unwrap();

    assert_eq!(a.work(&claim).await.unwrap(), Worked::Fenced(run));
    assert_eq!(each_item_once(&w).await, 0, "nothing was written");
    assert!(!holding(&w, &key).await.is_empty());
    assert_eq!(
        a.tick().await.unwrap(),
        Tick::Idle,
        "a paused run has no work"
    );

    // A claim taken before a pause stays fenced after the resume: the run is
    // running again, but at a later generation.
    runs::resume(&mut client, &ADMIN, run).await.unwrap();
    let stale = a.claim().await.unwrap().expect("a shard");
    runs::pause(&mut client, &ADMIN, run).await.unwrap();
    runs::resume(&mut client, &ADMIN, run).await.unwrap();
    assert_eq!(a.work(&stale).await.unwrap(), Worked::Fenced(run));
    assert_eq!(each_item_once(&w).await, 0, "nothing was written");

    a.drain_for_tests().await.unwrap();
    assert_eq!(state(&w, run).await.0, "completed");
    assert_eq!(
        holding(&w, &key).await,
        Vec::<String>::new(),
        "a secret is left"
    );
}

#[tokio::test]
async fn a_retired_profile_stops_its_run() {
    let (first, second) = (aws(6), aws(11));
    let mut chat = replies(&first);
    chat.extend(replies(&second));
    let w = world(chat, LEASE).await;
    said(&w, &first).await;
    said(&w, &second).await;
    let (profile, run) = publish(&w).await;
    let a = runner(&w, "a");
    a.start_queued().await.unwrap();
    // One chain a shard: the first batch loads the profile, published.
    let one = a.claim().await.unwrap().expect("a shard");
    assert_eq!(
        a.work(&one).await.unwrap(),
        Worked::Done {
            run,
            finished: true
        }
    );
    let written = each_item_once(&w).await;
    assert!(written > 0);
    let other = a.claim().await.unwrap().expect("a shard");
    let mut client = w.h.db.connect().await;
    profiles::retire(&mut client, &ADMIN, profile)
        .await
        .unwrap();

    // The worker still holds the profile as published; the fence refuses.
    assert_eq!(a.work(&other).await.unwrap(), Worked::Fenced(run));
    a.drain_for_tests().await.unwrap();
    let detail = runs::detail(&client, &ADMIN, run).await.unwrap();
    assert_eq!(detail.run.state, "failed");
    assert_eq!(detail.run.error.as_deref(), Some("its profile was retired"));
    assert_eq!(
        each_item_once(&w).await,
        written,
        "nothing more was written"
    );
    // The first chain was redacted before the retire; the other was not.
    let mut kept = 0;
    for key in [&first, &second] {
        if holding(&w, key).await.contains(&"thread_events".to_owned()) {
            kept += 1;
        }
    }
    assert_eq!(kept, 1, "one chain was done before the retire");
}

#[tokio::test]
async fn a_cancelled_run_stops_and_is_settled() {
    let key = aws(7);
    let w = world(replies(&key), LEASE).await;
    said(&w, &key).await;
    let (_, run) = publish(&w).await;
    let a = runner(&w, "a");
    a.start_queued().await.unwrap();
    let claim = a.claim().await.unwrap().expect("a shard");
    let mut client = w.h.db.connect().await;
    runs::cancel(&mut client, &ADMIN, run).await.unwrap();
    assert_eq!(a.work(&claim).await.unwrap(), Worked::Fenced(run));
    a.drain_for_tests().await.unwrap();
    let detail = runs::detail(&client, &ADMIN, run).await.unwrap();
    assert_eq!(detail.run.state, "cancelled");
    assert_eq!(detail.run.shards.total, detail.run.shards.cancelled);
    assert_eq!(each_item_once(&w).await, 0, "nothing was written");
}

#[tokio::test]
async fn a_busy_thread_is_deferred_and_swept_once_idle() {
    let (key, other) = (aws(8), aws(9));
    let w = world(
        // The model answers in turn: the deploy, the idle thread, then the
        // deploy once approved.
        vec![
            Reply::tool("d1", "deploy", json!({"env": key})),
            Reply::text(format!("noted {other}")),
            Reply::text("deployed"),
        ],
        LEASE,
    )
    .await;
    // One thread waits for an approval; another is idle.
    let busy = w.start(&format!("deploy with {key}"), json!({})).await;
    assert_eq!(w.settled(&busy).await["state"], "waiting_approval");
    let idle = w
        .start(&format!("remember {other}"), json!({"mode": "auto"}))
        .await;
    w.settled(&idle).await;

    let (_, run) = publish(&w).await;
    let a = runner(&w, "a");
    a.drain_for_tests().await.unwrap();
    let client = w.h.db.connect().await;
    let detail = runs::detail(&client, &ADMIN, run).await.unwrap();
    assert_eq!(
        detail.run.state, "completed",
        "a run does not wait for a busy thread"
    );
    assert_eq!(detail.run.deferred, 1);
    assert_eq!(
        detail.deferred_threads[0].thread_id,
        busy.parse::<Uuid>().unwrap()
    );
    assert_eq!(
        holding(&w, &other).await,
        Vec::<String>::new(),
        "the idle one is done"
    );
    assert!(!holding(&w, &key).await.is_empty(), "the busy one waits");

    // Still busy: the sweep leaves it.
    a.sweep().await.unwrap();
    assert_eq!(
        runs::detail(&client, &ADMIN, run)
            .await
            .unwrap()
            .run
            .deferred,
        1
    );

    assert_eq!(
        w.decide(&w.alice, &busy, "d1", "approve").await,
        StatusCode::ACCEPTED
    );
    assert_eq!(w.settled(&busy).await["state"], "idle");
    let swept = a.sweep().await.unwrap();
    assert!(swept.redacted() > 0, "{swept:?}");
    let detail = runs::detail(&client, &ADMIN, run).await.unwrap();
    assert_eq!(detail.run.deferred, 0);
    assert!(detail.deferred_threads[0].swept_at_unix.is_some());
    assert_eq!(
        holding(&w, &key).await,
        Vec::<String>::new(),
        "a secret is left"
    );
    memory_ok(&w, &busy).await;
}

#[tokio::test]
async fn runs_move_only_as_the_plan_says_and_only_for_an_admin() {
    let w = world(vec![], LEASE).await;
    let (profile, run) = publish(&w).await;
    let mut client = w.h.db.connect().await;
    let member = Principal::User {
        id: Uuid::new_v4(),
        instance_admin: false,
        via: hearth_control::principal::Via::Internal,
    };
    assert!(matches!(
        runs::list(&client, &member).await,
        Err(Error::Denied(_))
    ));
    assert!(matches!(
        runs::pause(&mut client, &member, run).await,
        Err(Error::Denied(_))
    ));

    // One unfinished run per profile.
    assert!(matches!(
        runs::start(&mut client, &ADMIN, profile).await,
        Err(Error::Conflict(_))
    ));
    assert!(matches!(
        runs::pause(&mut client, &ADMIN, run).await,
        Err(Error::Conflict(_))
    ));
    assert!(matches!(
        runs::resume(&mut client, &ADMIN, run).await,
        Err(Error::Conflict(_))
    ));
    let cancelled = runs::cancel(&mut client, &ADMIN, run).await.unwrap();
    assert_eq!(cancelled.state, "cancelling");
    runner(&w, "a").drain_for_tests().await.unwrap();
    assert_eq!(state(&w, run).await.0, "cancelled");
    assert!(matches!(
        runs::cancel(&mut client, &ADMIN, run).await,
        Err(Error::Conflict(_))
    ));
    // The database refuses a move the plan does not have, and a run that
    // goes back.
    for sql in [
        // Allowed by every column check; only the moves forbid it.
        "UPDATE redaction_runs SET state = 'queued', finished_at = NULL WHERE id = $1",
        "UPDATE redaction_runs SET generation = 1 WHERE id = $1",
        "DELETE FROM redaction_runs WHERE id = $1",
    ] {
        assert!(
            client.execute(sql, &[&run]).await.is_err(),
            "refused: {sql}"
        );
    }
    // A new run once the last one finished.
    let again = runs::start(&mut client, &ADMIN, profile).await.unwrap();
    assert_eq!(again.state, "queued");
    let actions: Vec<String> = client
        .query(
            "SELECT action FROM audit_events WHERE action LIKE 'redaction.run.%' ORDER BY chain_seq",
            &[],
        )
        .await
        .unwrap()
        .iter()
        .map(|r| r.get(0))
        .collect();
    assert_eq!(
        actions,
        [
            "redaction.run.requested",
            "redaction.run.cancelled",
            "redaction.run.stopped",
            "redaction.run.requested"
        ]
    );
}

#[tokio::test]
async fn a_shutdown_hands_its_shards_back() {
    let key = aws(10);
    let w = world(replies(&key), LEASE).await;
    said(&w, &key).await;
    publish(&w).await;
    let a = runner(&w, "a");
    a.start_queued().await.unwrap();
    a.claim().await.unwrap().expect("a shard");
    assert_eq!(a.release().await.unwrap(), 1);
    let held: i64 =
        w.h.db
            .connect()
            .await
            .query_one(
                "SELECT count(*) FROM redaction_shards WHERE state = 'running'",
                &[],
            )
            .await
            .unwrap()
            .get(0);
    assert_eq!(held, 0);
}

#[test]
fn settings_are_checked() {
    assert!(Settings::default().validate().is_ok());
    for bad in [
        Settings {
            workers: 9,
            ..Settings::default()
        },
        Settings {
            batch: 0,
            ..Settings::default()
        },
        Settings {
            lease_secs: 5,
            ..Settings::default()
        },
    ] {
        assert!(bad.validate().is_err(), "{bad:?}");
    }
    let parsed: Settings = toml::from_str("workers = 2\nbatch = 10").unwrap();
    assert_eq!(parsed.workers, 2);
    assert_eq!(parsed.batch, 10);
    assert_eq!(parsed.lease_secs, Settings::default().lease_secs);
    assert!(toml::from_str::<Settings>("worker = 2").is_err(), "a typo");
}

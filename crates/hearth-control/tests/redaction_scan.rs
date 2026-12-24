//! Historical redaction, slice 3 (docs/plans/historical-redaction.md): a
//! scan finds a thread's secrets wherever they were copied and replaces them
//! with exact markers (the journal, memory and its summaries, tool calls,
//! provider state, the thread, papercuts, tasks); memory still matches its
//! journal; a second pass writes nothing. Real thread runner, PostgreSQL and
//! SSH tools.
//!
//! Secrets are generated at run time, so no scanner sees a credential-shaped
//! literal in the source, and no assertion prints one.
use crate::common;

use std::time::Duration;

use axum::http::StatusCode;
use common::TestDb;
use common::agent::{World, world, world_of, world_with};
use hearth_control::memory::node_digest;
use hearth_control::models::ModelKind;
use hearth_control::papercuts;
use hearth_control::principal::Principal;
use hearth_control::redaction::profiles::{self, Profile};
use hearth_control::redaction::rules::{Matcher, RuleSet, install};
use hearth_control::redaction::scan::{self, Report};
use hearth_control::redaction::stores::{MEMORY, STORES};
use hearth_optchat::Part;
use hearth_testmodel::Reply;
use serde_json::{Value, json};
use uuid::Uuid;

const LEASE: Duration = Duration::from_secs(30);
const AWS: &str = "[REDACTED:aws-access-token]";
const GITHUB: &str = "[REDACTED:github-pat]";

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

fn github(seed: u64) -> String {
    let alnum = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";
    format!("ghp_{}", noise(seed, 36, alnum))
}

/// The default profile, published by the local admin. Tests migrate the
/// schema only, so the rule set `db::migrate` installs is installed here.
async fn published(w: &World) -> (Profile, Matcher) {
    let mut client = w.h.db.connect().await;
    install(&mut client, &RuleSet::embedded().unwrap())
        .await
        .unwrap();
    let draft = profiles::create_default(&mut client, &Principal::LocalAdmin)
        .await
        .unwrap();
    profiles::publish(&mut client, &Principal::LocalAdmin, draft.id)
        .await
        .unwrap();
    profiles::load(&client, draft.id).await.unwrap()
}

async fn scan_thread(w: &World, profile: &(Profile, Matcher), id: &str) -> Report {
    let mut client = w.h.db.connect().await;
    scan::scan_thread(
        &mut client,
        &profile.0,
        &profile.1,
        Uuid::new_v4(),
        None,
        id.parse().unwrap(),
    )
    .await
    .unwrap()
}

/// Every store but memory, two items a page, as a run cuts them.
async fn scan_stores(w: &World, profile: &(Profile, Matcher)) -> Vec<Report> {
    let client = w.h.db.connect().await;
    let run = Uuid::new_v4();
    let mut reports = Vec::new();
    for store in STORES.iter().filter(|s| !MEMORY.contains(&s.table)) {
        let mut after: Option<Value> = None;
        loop {
            let (report, next) = scan::scan_store(
                &client,
                &profile.0,
                &profile.1,
                run,
                None,
                store.table,
                after.as_ref(),
                2,
            )
            .await
            .unwrap();
            reports.push(report);
            match next {
                Some(key) => after = Some(key),
                None => break,
            }
        }
    }
    reports
}

/// The tables (the journal, every store, the audit log) with a row whose
/// text holds `needle`, in any case. Only names: never the text.
async fn holding(w: &World, needle: &str) -> Vec<String> {
    let client = w.h.db.connect().await;
    let mut found = Vec::new();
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

/// Tool arguments as an object, whether stored as one or as its JSON text.
fn arguments(value: &Value) -> Value {
    match value {
        Value::String(text) => serde_json::from_str(text).unwrap(),
        other => other.clone(),
    }
}

fn payloads<'a>(events: &'a [(String, Value)], kind: &str) -> Vec<&'a Value> {
    events
        .iter()
        .filter(|(k, _)| k == kind)
        .map(|(_, p)| p)
        .collect()
}

async fn memory_text(w: &World, id: &str) -> Vec<String> {
    let thread: Uuid = id.parse().unwrap();
    w.h.db
        .connect()
        .await
        .query(
            "SELECT text FROM thread_memory_log WHERE thread_id = $1 ORDER BY seq",
            &[&thread],
        )
        .await
        .unwrap()
        .iter()
        .map(|row| row.get(0))
        .collect()
}

async fn memory_check(w: &World, id: &str) -> hearth_control::threads::MemoryCheck {
    w.h.app
        .threads
        .check_memory(id.parse().unwrap())
        .await
        .unwrap()
}

async fn memory_ok(w: &World, id: &str) -> hearth_control::threads::MemoryCheck {
    let check = memory_check(w, id).await;
    assert!(
        check.ok(),
        "memory no longer matches its journal: {check:?}"
    );
    check
}

/// How much the redaction tables, receipts and audit log hold, and when a
/// receipt last changed.
async fn written(w: &World) -> (i64, i64, i64, i64, Option<String>) {
    let row =
        w.h.db
            .connect()
            .await
            .query_one(
                "SELECT (SELECT count(*) FROM thread_event_redactions),
                    (SELECT count(*) FROM redaction_records),
                    (SELECT count(*) FROM redaction_receipts),
                    (SELECT count(*) FROM audit_events),
                    (SELECT max(at)::text FROM redaction_receipts)",
                &[],
            )
            .await
            .unwrap();
    (row.get(0), row.get(1), row.get(2), row.get(3), row.get(4))
}

/// A settled thread that met three secrets: the person's message, a command,
/// its output, the model's reasoning and answer, a papercut and a task.
struct Secrets {
    key: String,
    token: String,
    other: String,
}

async fn a_thread_full_of_secrets() -> (World, String, Secrets) {
    let s = Secrets {
        key: aws(1),
        token: github(2),
        other: github(3),
    };
    let w = world_of(
        vec![
            Reply::tool(
                "b1",
                "bash",
                json!({"command": format!("printf '%s' {}", s.key)}),
            )
            .with_reasoning(json!({
                "type": "reasoning", "id": "rs_1",
                "summary": [{"type": "summary_text", "text": format!("push with {}", s.token)}]
            })),
            Reply::tool(
                "p1",
                "papercut",
                json!({
                    "summary": format!("found {} in a log", s.other),
                    "category": "other",
                    "detail": format!("the log said {}", s.other),
                }),
            ),
            Reply::tool(
                "t1",
                "task_add",
                json!({"title": format!("rotate {}", s.key), "detail": format!("{} leaked", s.key)}),
            ),
            Reply::text(format!("done; the key was {}", s.key)),
        ],
        LEASE,
        ModelKind::OpenaiResponses,
    )
    .await;
    let id = w
        .start(&format!("deploy with {}", s.key), json!({"mode": "auto"}))
        .await;
    let thread = w.settled(&id).await;
    assert_eq!(thread["state"], "idle", "{thread}");
    for secret in [&s.key, &s.token, &s.other] {
        assert!(
            !holding(&w, secret).await.is_empty(),
            "the fixture stores each secret"
        );
    }
    (w, id, s)
}

/// One `redaction_stores` row: table, key columns and types, text columns
/// and types, thread column.
type StoreRow = (
    String,
    Vec<String>,
    Vec<String>,
    Vec<String>,
    Vec<String>,
    Option<String>,
);

#[tokio::test]
async fn the_scanner_knows_the_stores_the_database_lets_it_redact() {
    let db = TestDb::new().await;
    let client = db.connect().await;
    // Byte order, as `known.sort()` below: the cluster's default collation
    // (en_US.utf8 in CI) puts `thread_renders` before `thread_render_snapshots`.
    let stored: Vec<StoreRow> = client
        .query(
            "SELECT table_name, key_columns, key_types, text_columns, text_types, thread_column
                   FROM redaction_stores ORDER BY table_name COLLATE \"C\"",
            &[],
        )
        .await
        .unwrap()
        .iter()
        .map(|r| (r.get(0), r.get(1), r.get(2), r.get(3), r.get(4), r.get(5)))
        .collect();
    let mut known: Vec<_> = STORES
        .iter()
        .map(|s| {
            (
                s.table.to_owned(),
                s.key.iter().map(|(c, _)| c.to_string()).collect::<Vec<_>>(),
                s.key.iter().map(|(_, t)| t.to_string()).collect::<Vec<_>>(),
                s.columns
                    .iter()
                    .map(|c| c.name.to_owned())
                    .collect::<Vec<_>>(),
                s.columns
                    .iter()
                    .map(|c| if c.json { "jsonb" } else { "text" }.to_owned())
                    .collect::<Vec<_>>(),
                s.thread.map(str::to_owned),
            )
        })
        .collect();
    known.sort();
    assert_eq!(known, stored);
}

#[tokio::test]
async fn a_threads_secrets_become_exact_markers_wherever_they_were_copied() {
    let (w, id, s) = a_thread_full_of_secrets().await;
    let profile = published(&w).await;
    let report = scan_thread(&w, &profile, &id).await;
    assert!(report.busy.is_empty() && report.stale == 0, "{report:?}");
    scan_stores(&w, &profile).await;

    for secret in [&s.key, &s.token, &s.other] {
        assert_eq!(
            holding(&w, secret).await,
            Vec::<String>::new(),
            "a secret is left"
        );
    }

    // The journal.
    let events = w.events(&id).await;
    assert_eq!(
        payloads(&events, "user.message")[0]["text"],
        format!("deploy with {AWS}")
    );
    let replies = payloads(&events, "assistant.message");
    assert_eq!(
        arguments(&replies[0]["tool_calls"][0]["arguments"]),
        json!({"command": format!("printf '%s' {AWS}")})
    );
    assert_eq!(
        replies.last().unwrap()["text"],
        format!("done; the key was {AWS}")
    );
    let results = payloads(&events, "tool.result");
    assert_eq!(
        results[0]["output"],
        format!("exit 0\n{AWS}\n"),
        "what the command printed"
    );

    // The thread, its calls, its provider state.
    assert_eq!(w.thread(&id).await["title"], format!("deploy with {AWS}"));
    let client = w.h.db.connect().await;
    let thread: Uuid = id.parse().unwrap();
    let call: Value = client
        .query_one(
            "SELECT arguments FROM thread_tool_calls WHERE thread_id = $1 AND call_id = 'b1'",
            &[&thread],
        )
        .await
        .unwrap()
        .get(0);
    assert_eq!(
        arguments(&call),
        json!({"command": format!("printf '%s' {AWS}")})
    );
    let reasoning: i64 = client
        .query_one(
            "SELECT count(*) FROM thread_provider_state
              WHERE thread_id = $1 AND items::text LIKE '%' || $2 || '%'",
            &[&thread, &format!("push with {GITHUB}")],
        )
        .await
        .unwrap()
        .get(0);
    assert_eq!(reasoning, 1, "the reasoning summary is redacted in place");

    // The papercut (its fingerprint follows its summary) and the task.
    let cut = client
        .query_one(
            "SELECT p.summary, p.fingerprint, o.detail
               FROM papercuts p JOIN papercut_occurrences o ON o.papercut_id = p.id",
            &[],
        )
        .await
        .unwrap();
    let summary: String = cut.get(0);
    assert_eq!(summary, format!("found {GITHUB} in a log"));
    assert_eq!(cut.get::<_, String>(1), papercuts::fingerprint(&summary));
    assert_eq!(cut.get::<_, String>(2), format!("the log said {GITHUB}"));
    let task = client
        .query_one("SELECT title, detail FROM machine_tasks", &[])
        .await
        .unwrap();
    assert_eq!(task.get::<_, String>(0), format!("rotate {AWS}"));
    assert_eq!(task.get::<_, String>(1), format!("{AWS} leaked"));

    // Memory still is what the journal implies.
    let memory = memory_text(&w, &id).await;
    assert_eq!(memory[0], format!("deploy with {AWS}"));
    assert_eq!(memory.last().unwrap(), &format!("done; the key was {AWS}"));
    memory_ok(&w, &id).await;

    // Each change of a store is a record and an audit row; both chains hold.
    let (records, audited): (i64, i64) = {
        let row = client
            .query_one(
                "SELECT (SELECT count(*) FROM redaction_records),
                        (SELECT count(*) FROM audit_events WHERE action = 'redaction.stored')",
                &[],
            )
            .await
            .unwrap();
        (row.get(0), row.get(1))
    };
    assert!(records > 0);
    assert_eq!(records, audited, "one audit row per redaction record");
    let verified = hearth_control::integrity::verify(&client, None)
        .await
        .unwrap();
    assert!(verified.ok(), "{:?}", verified.problems);
}

#[tokio::test]
async fn a_second_pass_reads_and_writes_nothing() {
    let (w, id, _) = a_thread_full_of_secrets().await;
    let profile = published(&w).await;
    let first = scan_thread(&w, &profile, &id).await;
    assert!(first.wrote(), "{first:?}");
    scan_stores(&w, &profile).await;
    let before = written(&w).await;

    let again = scan_thread(&w, &profile, &id).await;
    assert!(!again.wrote(), "{again:?}");
    assert_eq!(
        again.scanned(),
        0,
        "every item matches its receipt: {again:?}"
    );
    for page in scan_stores(&w, &profile).await {
        assert!(!page.wrote(), "{page:?}");
        assert_eq!(page.scanned(), 0, "{page:?}");
    }
    assert_eq!(written(&w).await, before, "nothing was written");
}

#[tokio::test]
async fn a_secret_cut_off_at_the_memory_cap_leaves_no_piece_behind() {
    let key = aws(4);
    // Enough output to be cut, with the key, on a line of its own, where
    // memory's first 1000 characters end (after the tool's `exit 0` line):
    // memory keeps a piece of it, which no rule matches.
    let command = format!(
        "head -c 983 /dev/zero | tr '\\0' x; printf '\\n%s\\n' {key}; head -c 3000 /dev/zero | tr '\\0' y"
    );
    let w = world(
        vec![
            Reply::tool("b1", "bash", json!({"command": command})),
            Reply::text("printed"),
        ],
        LEASE,
    )
    .await;
    let id = w.start("print it", json!({"mode": "auto"})).await;
    w.settled(&id).await;
    let tool_row = |memory: &[String]| {
        memory
            .iter()
            .find(|text| text.starts_with("bash "))
            .cloned()
            .unwrap()
    };
    // How much of the key the kept head of the output ends with.
    let piece = |row: &str| {
        let head = row
            .split(" → ")
            .nth(1)
            .unwrap()
            .split("\n[…")
            .next()
            .unwrap();
        (3..key.len()).rev().find(|n| head.ends_with(&key[..*n]))
    };
    let before = tool_row(&memory_text(&w, &id).await);
    assert!(
        piece(&before).is_some_and(|n| n >= 6),
        "the fixture cuts the key in memory, keeping a piece of it: {:?}",
        piece(&before)
    );

    let profile = published(&w).await;
    let report = scan_thread(&w, &profile, &id).await;
    assert!(report.wrote(), "{report:?}");
    let after = tool_row(&memory_text(&w, &id).await);
    assert_eq!(piece(&after), None, "no piece of the key is left");
    assert!(after.contains("[REDAC"), "the marker took the key's place");
    assert_eq!(
        holding(&w, &key).await,
        Vec::<String>::new(),
        "a secret is left"
    );
    memory_ok(&w, &id).await;
}

/// A thread whose memory alone shows a secret: the command's last word is
/// the key run on into four more letters, which no rule matches, but memory
/// keeps only the first 300 characters of a call's arguments, and they end
/// with the key.
async fn a_secret_only_memory_shows(w: &World) -> (String, String) {
    let key = aws(5);
    let id = w.start("run it", json!({"mode": "auto"})).await;
    w.settled(&id).await;
    let memory = memory_text(w, &id).await;
    assert!(
        memory
            .iter()
            .any(|text| text.contains(&format!("{key} → "))),
        "the fixture's cut ends with the key"
    );
    (id, key)
}

fn memory_only_replies() -> Vec<Reply> {
    let key = aws(5);
    // `{"command":"` is 12 characters and `true ` 5, so the key spans
    // characters 280 to 300 of the arguments.
    let command = format!("true {} {key}QQQQ", "a".repeat(262));
    vec![
        Reply::tool("b1", "bash", json!({"command": command})),
        Reply::text("ran"),
    ]
}

#[tokio::test]
async fn a_secret_only_memory_shows_is_redacted_there_and_memory_still_matches() {
    let w = world(memory_only_replies(), LEASE).await;
    let (id, key) = a_secret_only_memory_shows(&w).await;
    let profile = published(&w).await;
    let report = scan_thread(&w, &profile, &id).await;
    assert_eq!(
        report.memory_only.get("aws-access-token"),
        Some(&1),
        "{report:?}"
    );
    assert_eq!(
        holding(&w, &key).await,
        vec!["thread_events".to_owned(), "thread_tool_calls".to_owned()],
        "only where no rule matches it"
    );
    assert!(
        memory_text(&w, &id)
            .await
            .iter()
            .any(|text| text.contains(&format!("{AWS} → "))),
        "memory holds the marker"
    );
    let check = memory_ok(&w, &id).await;
    assert_eq!(check.redacted, 1, "{check:?}");

    let before = memory_text(&w, &id).await;
    let first_redacted = before.iter().position(|text| text.contains(AWS)).unwrap();
    let thread: Uuid = id.parse().unwrap();
    let owner = w.h.db.connect().await;
    owner
        .batch_execute("ALTER TABLE thread_memory_log DISABLE TRIGGER USER")
        .await
        .unwrap();
    owner
        .execute(
            "DELETE FROM thread_memory_log WHERE thread_id = $1 AND seq >= $2",
            &[&thread, &(first_redacted as i64)],
        )
        .await
        .unwrap();
    owner
        .batch_execute("ALTER TABLE thread_memory_log ENABLE TRIGGER USER")
        .await
        .unwrap();
    w.h.app
        .threads
        .restore_memory(&w.h.app.control, &Principal::LocalAdmin, thread)
        .await
        .unwrap();
    let after = memory_text(&w, &id).await;
    assert!(
        after.iter().all(|text| !text.contains(&key)),
        "restoration exposed a previously redacted secret"
    );
    assert_eq!(
        after, before,
        "restoration must reapply recorded redactions"
    );
    memory_ok(&w, &id).await;
}

#[tokio::test]
async fn a_successor_takes_over_redacted_memory_and_still_matches_its_journal() {
    let w = world_with(
        memory_only_replies(),
        vec![Reply::text("continued")],
        LEASE,
        ModelKind::OpenaiCompatible,
    )
    .await;
    let (id, _) = a_secret_only_memory_shows(&w).await;
    let profile = published(&w).await;
    scan_thread(&w, &profile, &id).await;

    let (status, next) = w
        .call(
            &w.alice.clone(),
            "POST",
            &format!("/api/v1/threads/{id}/successor"),
            Some(json!({"model": "small", "message": "go on"})),
        )
        .await;
    assert_eq!(
        status,
        StatusCode::CREATED,
        "a recorded redaction is no mismatch: {next}"
    );
    let successor = next["id"].as_str().unwrap().to_owned();
    w.settled(&successor).await;
    let check = memory_ok(&w, &successor).await;
    assert_eq!(check.redacted, 1, "the copied message: {check:?}");
    memory_ok(&w, &id).await;
}

#[tokio::test]
async fn a_thread_and_its_successor_are_redacted_together() {
    let key = aws(6);
    let w = world_with(
        vec![Reply::text(format!("the key is {key}"))],
        vec![Reply::text("noted")],
        LEASE,
        ModelKind::OpenaiCompatible,
    )
    .await;
    let id = w.start("what is the key?", json!({"mode": "auto"})).await;
    w.settled(&id).await;
    let (status, next) = w
        .call(
            &w.alice.clone(),
            "POST",
            &format!("/api/v1/threads/{id}/successor"),
            Some(json!({"model": "small", "message": "remember it"})),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{next}");
    let successor = next["id"].as_str().unwrap().to_owned();
    w.settled(&successor).await;

    let profile = published(&w).await;
    // Scanning the successor reaches its predecessor's journal.
    let report = scan_thread(&w, &profile, &successor).await;
    assert!(report.busy.is_empty() && report.stale == 0, "{report:?}");
    assert_eq!(
        holding(&w, &key).await,
        Vec::<String>::new(),
        "a secret is left"
    );
    memory_ok(&w, &id).await;
    memory_ok(&w, &successor).await;
}

#[tokio::test]
async fn a_turn_waiting_for_an_approval_is_left_for_later() {
    let key = aws(7);
    // Its text is in the journal only: memory takes a turn when it ends.
    let w = world(
        vec![
            Reply::tool("d1", "deploy", json!({"env": key})),
            Reply::text("deployed"),
        ],
        LEASE,
    )
    .await;
    let id = w.start(&format!("deploy with {key}"), json!({})).await;
    let thread = w.settled(&id).await;
    assert_eq!(thread["state"], "waiting_approval", "{thread}");
    let profile = published(&w).await;
    let before = written(&w).await;

    let report = scan_thread(&w, &profile, &id).await;
    assert!(report.busy.contains(&id.parse().unwrap()), "{report:?}");
    assert!(!report.wrote(), "{report:?}");
    assert_eq!(written(&w).await, before, "nothing was written");
    assert!(
        holding(&w, &key)
            .await
            .contains(&"thread_events".to_owned()),
        "the paused turn keeps its text"
    );

    assert_eq!(
        w.decide(&w.alice, &id, "d1", "approve").await,
        StatusCode::ACCEPTED
    );
    assert_eq!(w.settled(&id).await["state"], "idle");
    let report = scan_thread(&w, &profile, &id).await;
    assert!(report.busy.is_empty(), "{report:?}");
    assert_eq!(
        holding(&w, &key).await,
        Vec::<String>::new(),
        "a secret is left"
    );
    memory_ok(&w, &id).await;
}

#[tokio::test]
async fn summaries_are_redacted_and_only_digests_that_held_are_made_again() {
    let key = aws(8);
    let w = world(vec![Reply::text(format!("the key is {key}"))], LEASE).await;
    let id = w
        .start(&format!("keep {key}"), json!({"mode": "auto"}))
        .await;
    w.settled(&id).await;
    let thread: Uuid = id.parse().unwrap();
    let client = w.h.db.connect().await;
    let log: Vec<(String, String)> = client
        .query(
            "SELECT kind, text FROM thread_memory_log WHERE thread_id = $1 ORDER BY seq",
            &[&thread],
        )
        .await
        .unwrap()
        .iter()
        .map(|r| (r.get(0), r.get(1)))
        .collect();
    assert_eq!(log.len(), 2, "{log:?}");
    // Two leaves with their digests, and a parent whose digest is wrong.
    let lines = [
        format!("{}: {}", log[0].0, log[0].1),
        format!("{}: {}", log[1].0, log[1].1),
        format!("asked to keep {key}; told it back"),
    ];
    let wrong = "0".repeat(64);
    let nodes = [
        (
            0_u32,
            0_u64,
            node_digest(
                Part { level: 0, index: 0 },
                [log[0].0.as_str(), log[0].1.as_str()],
                &lines[0],
            ),
        ),
        (
            0,
            1,
            node_digest(
                Part { level: 0, index: 1 },
                [log[1].0.as_str(), log[1].1.as_str()],
                &lines[1],
            ),
        ),
        (1, 0, wrong.clone()),
    ];
    for ((level, index, digest), line) in nodes.iter().zip(&lines) {
        client
            .execute(
                "INSERT INTO thread_memory_nodes (thread_id, level, idx, text, oldest_at, source, digest)
                 VALUES ($1, $2, $3, $4, 0, 'verbatim', $5)",
                &[&thread, &(*level as i32), &(*index as i64), line, digest],
            )
            .await
            .unwrap();
    }
    let before = memory_check(&w, &id).await;
    assert!(before.differing.is_empty(), "{before:?}");
    assert_eq!(before.mismatched, vec![(1, 0)], "{before:?}");

    let profile = published(&w).await;
    let report = scan_thread(&w, &profile, &id).await;
    assert_eq!(report.summaries_redigested, 2, "{report:?}");
    let stored: Vec<(String, String)> = client
        .query(
            "SELECT text, digest FROM thread_memory_nodes WHERE thread_id = $1 ORDER BY level, idx",
            &[&thread],
        )
        .await
        .unwrap()
        .iter()
        .map(|r| (r.get(0), r.get(1)))
        .collect();
    let texts: Vec<&str> = stored.iter().map(|(text, _)| text.as_str()).collect();
    assert_eq!(
        texts,
        [
            format!("user: keep {AWS}"),
            format!("talk: the key is {AWS}"),
            format!("asked to keep {AWS}; told it back"),
        ]
    );
    assert_eq!(stored[2].1, wrong, "a digest that did not hold is kept");
    let after = memory_check(&w, &id).await;
    assert!(after.differing.is_empty(), "{after:?}");
    assert_eq!(after.mismatched, vec![(1, 0)], "still found: {after:?}");
}

#[tokio::test]
async fn the_marker_lets_only_a_stores_text_columns_change() {
    let w = world(
        vec![
            Reply::tool("b1", "bash", json!({"command": "true"})),
            Reply::text("ran"),
        ],
        LEASE,
    )
    .await;
    let id = w.start("run it", json!({"mode": "auto"})).await;
    w.settled(&id).await;
    let thread: Uuid = id.parse().unwrap();
    let owner = w.h.db.connect().await;
    let update = |sql: &'static str| {
        let owner = &owner;
        async move {
            owner
                .batch_execute(&format!(
                    "BEGIN; SELECT set_config('hearth.redacting', 'thread_tool_calls', true);
                     {sql} WHERE thread_id = '{thread}'; COMMIT;"
                ))
                .await
                .map_err(|e| e.as_db_error().unwrap().message().to_owned())
        }
    };
    let refused = update("UPDATE thread_tool_calls SET tool = 'other'")
        .await
        .unwrap_err();
    assert!(refused.contains("only changes its state"), "{refused}");
    owner.batch_execute("ROLLBACK").await.unwrap();
    update("UPDATE thread_tool_calls SET arguments = '{\"command\": \"[REDACTED:x]\"}'")
        .await
        .unwrap();
}

#[tokio::test]
async fn redacted_text_is_cut_to_its_columns_limit() {
    let key = aws(9);
    // 196 characters: within a task title's 200, but not once the marker
    // replaces the key.
    let title = format!("{} {key}", "a".repeat(175));
    let w = world(
        vec![
            Reply::tool("t1", "task_add", json!({"title": title})),
            Reply::text("added"),
        ],
        LEASE,
    )
    .await;
    let id = w.start("add the task", json!({"mode": "auto"})).await;
    w.settled(&id).await;
    let profile = published(&w).await;
    let cut: u64 = scan_stores(&w, &profile).await.iter().map(|r| r.cut).sum();
    assert_eq!(cut, 1);
    let stored: String =
        w.h.db
            .connect()
            .await
            .query_one("SELECT title FROM machine_tasks", &[])
            .await
            .unwrap()
            .get(0);
    assert_eq!(stored.chars().count(), 200);
    assert_eq!(
        stored,
        format!("{} {}", "a".repeat(175), &AWS[..24]),
        "the marker is cut, the key is gone"
    );
}

#[tokio::test]
async fn redact_stored_changes_only_what_it_is_given_for_a_published_profile() {
    let key = aws(10);
    let w = world(vec![Reply::text("ok")], LEASE).await;
    let id = w
        .start(&format!("keep {key}"), json!({"mode": "auto"}))
        .await;
    w.settled(&id).await;
    let thread: Uuid = id.parse().unwrap();
    let mut client = w.h.db.connect().await;
    install(&mut client, &RuleSet::embedded().unwrap())
        .await
        .unwrap();
    let (content, digest): (Value, Vec<u8>) = {
        let row = client
            .query_one(
                "SELECT jsonb_build_object('title', title, 'verify', verify, 'preamble', preamble),
                        sha256(convert_to(jsonb_build_object('title', title, 'verify', verify,
                                                             'preamble', preamble)::text, 'UTF8'))
                   FROM threads WHERE id = $1",
                &[&thread],
            )
            .await
            .unwrap();
        (row.get(0), row.get(1))
    };
    let key_of = json!({"id": thread});
    let mut redacted = content.clone();
    redacted["title"] = json!(format!("keep {AWS}"));
    let call_client = w.h.db.connect().await;
    let call =
        |table: &'static str, key: Value, expected: Vec<u8>, content: Value, profile: Uuid| {
            let client = &call_client;
            async move {
                client
                    .query_one(
                        "SELECT redact_stored($1, $2, $3, $4, $5, $6, '{}')",
                        &[&table, &key, &expected, &content, &profile, &Uuid::new_v4()],
                    )
                    .await
                    .map(|row| row.get::<_, String>(0))
                    .map_err(|e| e.as_db_error().unwrap().message().to_owned())
            }
        };

    let draft = profiles::create_default(&mut client, &Principal::LocalAdmin)
        .await
        .unwrap();
    let refused = call(
        "threads",
        key_of.clone(),
        digest.clone(),
        redacted.clone(),
        draft.id,
    )
    .await
    .unwrap_err();
    assert!(refused.contains("published"), "{refused}");
    profiles::publish(&mut client, &Principal::LocalAdmin, draft.id)
        .await
        .unwrap();
    let profile = draft.id;

    let journal = call(
        "thread_events",
        key_of.clone(),
        digest.clone(),
        redacted.clone(),
        profile,
    )
    .await
    .unwrap_err();
    assert!(journal.contains("not a store"), "{journal}");
    let mut extra = redacted.clone();
    extra["model"] = json!("other");
    let refused = call("threads", key_of.clone(), digest.clone(), extra, profile)
        .await
        .unwrap_err();
    assert!(refused.contains("sets exactly"), "{refused}");
    let mut retyped = redacted.clone();
    retyped["verify"] = json!("echo");
    let refused = call("threads", key_of.clone(), digest.clone(), retyped, profile)
        .await
        .unwrap_err();
    assert!(refused.contains("type"), "{refused}");
    assert_eq!(
        call(
            "threads",
            key_of.clone(),
            vec![0; 32],
            redacted.clone(),
            profile
        )
        .await
        .unwrap(),
        "stale"
    );

    assert_eq!(
        call(
            "threads",
            key_of.clone(),
            digest.clone(),
            redacted.clone(),
            profile
        )
        .await
        .unwrap(),
        "applied"
    );
    let row = client
        .query_one("SELECT title, model FROM threads WHERE id = $1", &[&thread])
        .await
        .unwrap();
    assert_eq!(row.get::<_, String>(0), format!("keep {AWS}"));
    assert_eq!(row.get::<_, String>(1), "chat", "nothing else changed");
    let records: i64 = client
        .query_one(
            "SELECT count(*) FROM redaction_records WHERE table_name = 'threads' AND key = $1",
            &[&key_of],
        )
        .await
        .unwrap()
        .get(0);
    assert_eq!(records, 1);
}

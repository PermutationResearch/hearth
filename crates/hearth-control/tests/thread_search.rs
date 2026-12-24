//! `thread_search` (docs/plans/thread-search.md): a thread searches the
//! journals of the threads its starter may view, as viewing a thread is
//! decided; excerpts come from the payloads as stored, so a redacted secret
//! is not found. Real thread runner, PostgreSQL and SSH tools.
use crate::common;

use std::time::Duration;

use axum::http::StatusCode;
use common::agent::{World, world};
use hearth_control::principal::Principal;
use hearth_control::redaction::profiles;
use hearth_control::redaction::rules::{RuleSet, install};
use hearth_control::redaction::scan;
use hearth_testmodel::Reply;
use serde_json::{Value, json};
use uuid::Uuid;

const LEASE: Duration = Duration::from_secs(30);

/// A search the model makes, then its answer.
fn searching(query: Value) -> [Reply; 2] {
    [
        Reply::tool("s1", "thread_search", query),
        Reply::text("searched"),
    ]
}

/// The output of each search a thread made.
async fn found(w: &World, id: &str) -> Vec<String> {
    w.results(id)
        .await
        .iter()
        .map(|r| r["output"].as_str().unwrap_or_default().to_owned())
        .collect()
}

/// Start a thread as `token` on `team`/`machine` and wait for it.
async fn run_on(w: &World, token: &str, team: &str, machine: &str, message: &str) -> String {
    let (status, thread) = w
        .call(
            token,
            "POST",
            &format!("/api/v1/teams/{team}/machines/{machine}/threads"),
            Some(json!({"message": message, "workdir": w.sshd.work().display().to_string(), "mode": "auto"})),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{thread}");
    let id = thread["id"].as_str().unwrap().to_owned();
    // Read back as its starter: someone else may not view it.
    w.h.app.threads.idle_for_tests().await;
    let (_, settled) = w
        .call(token, "GET", &format!("/api/v1/threads/{id}"), None)
        .await;
    assert_eq!(settled["state"], "idle", "{settled}");
    id
}

/// A machine `name` in `team`, made by `token`, that the test sshd accepts.
async fn machine(w: &World, token: &str, team: &str, name: &str) {
    let (status, body) = w
        .call(
            token,
            "POST",
            &format!("/api/v1/teams/{team}/machines"),
            Some(json!({"name": name, "image": "ubuntu"})),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let principal: String =
        w.h.db
            .connect()
            .await
            .query_one(
                "SELECT m.host_machine_name FROM machines m JOIN teams t ON t.id = m.team_id
              WHERE t.slug = $1 AND m.name = $2",
                &[&team, &name],
            )
            .await
            .unwrap()
            .get(0);
    w.sshd.allow(&principal);
}

#[tokio::test]
async fn a_search_finds_what_was_asked_answered_and_run_with_excerpts() {
    let mut replies = vec![
        Reply::tool(
            "b1",
            "bash",
            json!({"command": "printf 'the build printed quokkagrain twice'"}),
        ),
        Reply::text("the cache key is marmotfield"),
    ];
    for query in [
        json!({"query": "wombatcrest"}),
        json!({"query": "marmotfield"}),
        json!({"query": "quokkagrain"}),
        json!({"query": "\"printed quokkagrain\""}),
        json!({"query": "marmotfield or nothingmatches"}),
        json!({"query": "marmotfield -cache"}),
        json!({"query": "nothingmatches"}),
        // Only earlier searches' results say this word.
        json!({"query": "instructions"}),
        // A thread that does not exist holds nothing.
        json!({"query": "wombatcrest", "thread": "00000000-0000-0000-0000-000000000000"}),
    ] {
        replies.extend(searching(query));
    }
    let w = world(replies, LEASE).await;
    let first = w
        .start("where did wombatcrest go?", json!({"mode": "auto"}))
        .await;
    w.settled(&first).await;

    let mut outputs = Vec::new();
    for _ in 0..9 {
        let id = w.start("search", json!({"mode": "auto"})).await;
        w.settled(&id).await;
        outputs.extend(found(&w, &id).await);
    }
    let hit = |output: &str, kind: &str, word: &str| {
        output.contains(&format!(
            "thread {first} \"where did wombatcrest go?\" on dev"
        )) && output.contains(&format!("({kind},"))
            && output.contains(&format!("«{word}»"))
    };
    assert!(
        hit(&outputs[0], "user.message", "wombatcrest"),
        "{}",
        outputs[0]
    );
    assert!(
        hit(&outputs[1], "assistant.message", "marmotfield"),
        "{}",
        outputs[1]
    );
    // The command (in the call) and what it printed.
    assert!(
        hit(&outputs[2], "assistant.message", "quokkagrain"),
        "{}",
        outputs[2]
    );
    assert!(
        hit(&outputs[2], "tool.result", "quokkagrain"),
        "{}",
        outputs[2]
    );
    assert!(
        outputs[2].starts_with("Messages from this team's threads you can view"),
        "{}",
        outputs[2]
    );
    // A phrase, either word, a word left out.
    assert!(hit(&outputs[3], "tool.result", "printed"), "{}", outputs[3]);
    assert!(
        hit(&outputs[4], "assistant.message", "marmotfield"),
        "{}",
        outputs[4]
    );
    assert!(
        outputs[5].starts_with("No message matches"),
        "{}",
        outputs[5]
    );
    assert_eq!(outputs[6], "No message matches \"nothingmatches\".");
    assert_eq!(
        outputs[7], "No message matches \"instructions\".",
        "a search's own results are not searched"
    );
    assert_eq!(outputs[8], "No message matches \"wombatcrest\".");
}

#[tokio::test]
async fn a_search_finds_only_threads_on_machines_its_starter_may_view() {
    let mut replies = vec![Reply::text("noted")];
    for _ in 0..3 {
        replies.extend(searching(json!({"query": "pangolinvault"})));
    }
    let w = world(replies, LEASE).await;
    machine(&w, &w.carol.clone(), "acme", "ops").await;
    let theirs = run_on(
        &w,
        &w.carol.clone(),
        "acme",
        "ops",
        "pangolinvault rotates on friday",
    )
    .await;

    // Alice has no grant on ops.
    let alice = w.start("search", json!({"mode": "auto"})).await;
    w.settled(&alice).await;
    assert_eq!(
        found(&w, &alice).await,
        ["No message matches \"pangolinvault\"."]
    );

    // A viewer grant is enough.
    let (status, body) = w
        .call(
            &w.carol.clone(),
            "PUT",
            "/api/v1/teams/acme/machines/ops/grants/alice@example.test",
            Some(json!({"role": "viewer"})),
        )
        .await;
    assert!(status.is_success(), "{status} {body}");
    let alice = w.start("search", json!({"mode": "auto"})).await;
    w.settled(&alice).await;
    let output = found(&w, &alice).await.join("\n");
    assert!(output.contains(&format!("thread {theirs} ")), "{output}");
    assert!(output.contains("on ops"), "{output}");

    // Revoked, it is gone again on the next search.
    let (status, body) = w
        .call(
            &w.carol.clone(),
            "DELETE",
            "/api/v1/teams/acme/machines/ops/grants/alice@example.test",
            None,
        )
        .await;
    assert!(status.is_success(), "{status} {body}");
    let alice = w.start("search", json!({"mode": "auto"})).await;
    w.settled(&alice).await;
    assert_eq!(
        found(&w, &alice).await,
        ["No message matches \"pangolinvault\"."]
    );
}

#[tokio::test]
async fn a_team_admin_finds_only_machines_they_hold_a_grant_on_never_another_team() {
    let mut replies = vec![
        Reply::text("noted"),
        Reply::text("noted"),
        Reply::text("noted"),
    ];
    replies.extend(searching(json!({"query": "ibexledger"})));
    let w = world(replies, LEASE).await;
    let (status, body) = w
        .call(
            &w.admin.clone(),
            "POST",
            "/api/v1/teams",
            Some(json!({"slug": "beta", "name": "Beta"})),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let (status, body) = w
        .call(
            &w.admin.clone(),
            "POST",
            "/api/v1/teams/beta/members",
            Some(json!({"email": "carol@example.test", "role": "admin"})),
        )
        .await;
    assert!(status.is_success(), "{status} {body}");
    machine(&w, &w.carol.clone(), "beta", "b1").await;
    machine(&w, &w.alice.clone(), "acme", "ops").await;

    // Alice's threads on dev and ops, and Carol's own thread in the other team.
    let acme = w
        .start("ibexledger is in acme", json!({"mode": "auto"}))
        .await;
    w.settled(&acme).await;
    let ops = run_on(&w, &w.alice.clone(), "acme", "ops", "ibexledger is on ops").await;
    let beta = run_on(&w, &w.carol.clone(), "beta", "b1", "ibexledger is in beta").await;

    // Carol, a team admin, holds no role on dev until she grants herself one.
    let (status, body) = w
        .call(
            &w.carol.clone(),
            "PUT",
            "/api/v1/teams/acme/machines/dev/grants/carol@example.test",
            Some(json!({"role": "editor"})),
        )
        .await;
    assert!(status.is_success(), "{status} {body}");
    let carol = run_on(&w, &w.carol.clone(), "acme", "dev", "search").await;
    let output = found(&w, &carol).await.join("\n");
    assert!(output.contains(&format!("thread {acme} ")), "{output}");
    assert!(
        !output.contains(&ops),
        "a machine she holds no grant on: {output}"
    );
    assert!(!output.contains(&beta), "another team's thread: {output}");
}

/// Whether the index matches `query` in `thread`'s journal: the expression
/// the tool searches.
async fn indexed(w: &World, thread: &str, query: &str) -> bool {
    let thread: Uuid = thread.parse().unwrap();
    w.h.db
        .connect()
        .await
        .query_one(
            "SELECT count(*) > 0 FROM thread_events
              WHERE thread_id = $1
                AND kind IN ('user.message', 'assistant.message', 'tool.result', 'verify.failed', 'turn.failed')
                AND to_tsvector('simple'::regconfig, thread_event_search_text(kind, payload))
                    @@ websearch_to_tsquery('simple', $2)",
            &[&thread, &query],
        )
        .await
        .unwrap()
        .get(0)
}

#[tokio::test]
async fn a_redacted_secret_is_not_found_and_its_marker_is() {
    // An AWS-shaped key, made at run time; searches name the word beside it,
    // so the key never enters a searching thread's own call.
    let key = format!(
        "AKIA{}",
        (0..16)
            .map(|i| b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567"[(i * 7 + 3) % 32] as char)
            .collect::<String>()
    );
    let mut replies = vec![Reply::text("stored")];
    for query in ["otterquill", "otterquill", "aws-access-token"] {
        replies.extend(searching(json!({"query": query})));
    }
    let w = world(replies, LEASE).await;
    let target = w
        .start(
            &format!("otterquill: the key is {key}"),
            json!({"mode": "auto"}),
        )
        .await;
    w.settled(&target).await;
    let search = || async {
        let id = w.start("search", json!({"mode": "auto"})).await;
        w.settled(&id).await;
        found(&w, &id).await.join("\n")
    };
    let before = search().await;
    assert!(
        before.contains(&format!("thread {target} ")),
        "found before"
    );
    assert!(before.contains(&key), "the excerpt shows the key before");
    assert!(
        indexed(&w, &target, &key).await,
        "the key is indexed before"
    );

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
    let (profile, matcher) = profiles::load(&client, draft.id).await.unwrap();
    let report = scan::scan_thread(
        &mut client,
        &profile,
        &matcher,
        Uuid::new_v4(),
        None,
        target.parse().unwrap(),
    )
    .await
    .unwrap();
    assert!(report.redacted() > 0, "{report:?}");

    let after = search().await;
    assert!(
        after.contains(&format!("thread {target} ")),
        "still found by its other words"
    );
    assert!(!after.contains(&key), "no excerpt shows the key");
    assert!(
        after.contains("[REDACTED:aws-access-token]"),
        "{after:.300}"
    );
    assert!(
        !indexed(&w, &target, &key).await,
        "the key is no longer indexed"
    );
    let marker = search().await;
    assert!(
        marker.contains(&format!("thread {target} ")),
        "the marker is found"
    );
}

#[tokio::test]
async fn text_past_the_first_100000_characters_is_not_searchable() {
    // 27,000 numbered words: the first 100,000 characters end near word 14,285.
    let db = common::TestDb::new().await;
    let client = db.connect().await;
    let words: Vec<String> = (0..27_000).map(|i| format!("w{i:05}")).collect();
    let text = words.join(" ");
    let row = client
        .query_one(
            "WITH e AS (SELECT thread_event_search_text('user.message', jsonb_build_object('text', $1::text)) AS t)
             SELECT length(t), to_tsvector('simple'::regconfig, t) @@ 'w00100'::tsquery,
                    to_tsvector('simple'::regconfig, t) @@ 'w20000'::tsquery
               FROM e",
            &[&text],
        )
        .await
        .unwrap();
    assert_eq!(row.get::<_, i32>(0), 100_000);
    assert!(row.get::<_, bool>(1), "an early word is found");
    assert!(!row.get::<_, bool>(2), "a word past the cut is not");
}

#[tokio::test]
async fn a_search_without_a_query_or_with_a_bad_limit_is_refused() {
    let mut replies = Vec::new();
    for query in [
        json!({"query": "  "}),
        json!({"query": "x", "limit": 0}),
        json!({"query": "x", "limit": 21}),
        json!({"query": "x", "thread": "not-a-thread"}),
        json!({"query": "x".repeat(501)}),
    ] {
        replies.extend(searching(query));
    }
    let w = world(replies, LEASE).await;
    let mut outputs = Vec::new();
    for _ in 0..5 {
        let id = w.start("search", json!({"mode": "auto"})).await;
        w.settled(&id).await;
        let results = w.results(&id).await;
        assert_eq!(results[0]["is_error"], true, "{results:?}");
        outputs.push(results[0]["output"].as_str().unwrap().to_owned());
    }
    assert_eq!(outputs[0], "thread_search needs a `query`");
    assert!(outputs[1].contains("from 1 to 20"), "{}", outputs[1]);
    assert!(outputs[2].contains("from 1 to 20"), "{}", outputs[2]);
    assert_eq!(outputs[3], "`thread` is a thread id");
    assert!(
        outputs[4].contains("at most 500 characters"),
        "{}",
        outputs[4]
    );
}

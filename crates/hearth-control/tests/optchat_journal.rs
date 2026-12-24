//! OptChat on the thread journal (docs/plans/optchat-journal-spike.md).
//!
//! - The memory log is what the journal implies.
//! - Summaries carry provenance.
//! - The tree survives a SIGKILLed control-plane process, a machine
//!   stop/start and lost log rows.
//!
//! Real PostgreSQL, scripted models, FakeRpc hosts. No guest boots and no
//! provider is paid.
use crate::common;

use std::os::unix::process::ExitStatusExt;
use std::process::{Child, Command, Stdio};
use std::time::Duration;

use axum::http::StatusCode;
use common::harness::Harness;
use hearth_control::memory;
use hearth_control::models::{ModelConfig, ModelKind, Models};
use hearth_control::principal::Principal;
use hearth_control::threads::{MemoryCheck, Threads};
use hearth_optchat::Limits;
use hearth_testmodel::{Reply, ScriptedModel, Usage};
use serde_json::{Value, json};
use uuid::Uuid;

/// Set in the child process of the restart tests: what it is to do.
const CHILD: &str = "HEARTH_OPTCHAT_CHILD";
const LEASE: Duration = Duration::from_millis(1_500);

fn model(name: &str, base_url: &str) -> ModelConfig {
    model_timing(name, base_url, 30)
}

fn model_timing(name: &str, base_url: &str, timeout_secs: u64) -> ModelConfig {
    ModelConfig {
        name: name.into(),
        kind: ModelKind::OpenaiCompatible,
        base_url: base_url.into(),
        model: format!("{name}-v1"),
        key_file: None,
        input_usd_per_mtok: 3.0,
        output_usd_per_mtok: 15.0,
        cache_read_usd_per_mtok: 0.3,
        cache_write_usd_per_mtok: 3.75,
        context_window_tokens: Some(32_000),
        max_output_tokens: 1024,
        timeout_secs,
        // Requests carry cache breakpoints, so M1 measures the wire layout.
        prompt_cache: Some(true),
    }
}

fn threads(pool: deadpool_postgres::Pool, chat: &str, small: &str, limits: Limits) -> Threads {
    threads_with(
        pool,
        chat,
        small,
        Options {
            limits,
            ..Options::default()
        },
    )
}

/// How a test's control plane is set up beyond its models.
#[derive(Clone, Copy)]
struct Options {
    limits: Limits,
    background: bool,
    compressor_timeout_secs: u64,
    /// A real OpenAI-compatible model for both chat and compressor, in place
    /// of the scripted ones (the real-engine measurement only).
    real_model: Option<&'static str>,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            limits: Limits::default(),
            background: false,
            compressor_timeout_secs: 30,
            real_model: None,
        }
    }
}

fn threads_with(
    pool: deadpool_postgres::Pool,
    chat: &str,
    small: &str,
    options: Options,
) -> Threads {
    let (chat, small) = options.real_model.map_or((chat, small), |url| (url, url));
    let configs = vec![
        model("chat", chat),
        model_timing("small", small, options.compressor_timeout_secs),
    ];
    Threads::new(
        pool,
        Models::from_config(&configs, Some("chat"), Some("small")).unwrap(),
        LEASE,
    )
    .with_limits(options.limits)
    .with_background_compaction(options.background)
}

struct World {
    h: Harness,
    chat: ScriptedModel,
    compressor: ScriptedModel,
    alice: String,
    limits: Limits,
    options: Options,
}

impl World {
    async fn new(chat: Vec<Reply>, summaries: Vec<Reply>) -> Self {
        Self::with_limits(chat, summaries, Limits::default()).await
    }

    async fn with_limits(chat: Vec<Reply>, summaries: Vec<Reply>, limits: Limits) -> Self {
        Self::with_options(
            chat,
            summaries,
            Options {
                limits,
                ..Options::default()
            },
        )
        .await
    }

    async fn with_options(chat: Vec<Reply>, summaries: Vec<Reply>, options: Options) -> Self {
        let limits = options.limits;
        let chat = ScriptedModel::start(chat).await.unwrap();
        let compressor = ScriptedModel::start(summaries).await.unwrap();
        let (chat_url, small_url) = (chat.base_url(), compressor.base_url());
        let h =
            Harness::with_threads(move |pool| threads_with(pool, &chat_url, &small_url, options))
                .await;
        let admin = h.login("root-admin").await;
        let alice = h.login("alice").await;
        for (route, body) in [
            ("/api/v1/teams", json!({"slug":"acme", "name":"Acme"})),
            (
                "/api/v1/teams/acme/members",
                json!({"email":"alice@example.test", "role":"member"}),
            ),
        ] {
            let (status, reply, _) = h.call("POST", route, Some(&admin), Some(body)).await;
            assert!(status.is_success(), "{route}: {reply}");
        }
        let (status, body, _) = h
            .call(
                "POST",
                "/api/v1/teams/acme/machines",
                Some(&alice),
                Some(json!({"name":"dev", "image":"ubuntu"})),
            )
            .await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        Self {
            h,
            chat,
            compressor,
            alice,
            limits,
            options,
        }
    }

    /// Another control-plane instance on the same database.
    fn instance(&self) -> Threads {
        threads_with(
            self.h.db.pool.clone(),
            &self.chat.base_url(),
            &self.compressor.base_url(),
            self.options,
        )
    }

    /// Send a message and return without waiting for the turn.
    async fn send(&self, id: Uuid, text: &str) {
        let (status, body, _) = self
            .h
            .call(
                "POST",
                &format!("/api/v1/threads/{id}/messages"),
                Some(&self.alice),
                Some(json!({"text":text})),
            )
            .await;
        assert_eq!(status, StatusCode::ACCEPTED, "{body}");
    }

    async fn wait_for(&self, what: &str, done: impl AsyncFn(&World) -> bool) {
        let deadline = std::time::Instant::now() + Duration::from_secs(20);
        while !done(self).await {
            assert!(
                std::time::Instant::now() < deadline,
                "timed out waiting for {what}"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    /// The `context.compaction` events of background passes.
    async fn background_events(&self, id: Uuid) -> Vec<Value> {
        self.journal(id)
            .await
            .into_iter()
            .filter(|e| e["kind"] == "context.compaction" && e["payload"]["background"] == true)
            .map(|e| e["payload"].clone())
            .collect()
    }

    /// Start a thread and return without waiting for its first turn.
    async fn start_only(&self, text: &str) -> Uuid {
        let (status, body, _) = self
            .h
            .call(
                "POST",
                "/api/v1/teams/acme/machines/dev/threads",
                Some(&self.alice),
                Some(json!({"message":text})),
            )
            .await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        body["id"].as_str().unwrap().parse().unwrap()
    }

    async fn start(&self, text: &str) -> Uuid {
        let (status, body, _) = self
            .h
            .call(
                "POST",
                "/api/v1/teams/acme/machines/dev/threads",
                Some(&self.alice),
                Some(json!({"message":text})),
            )
            .await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        self.h.app.threads.idle_for_tests().await;
        body["id"].as_str().unwrap().parse().unwrap()
    }

    /// A message, and the turn it starts run to its end.
    async fn turn(&self, id: Uuid, text: &str) {
        let (status, body, _) = self
            .h
            .call(
                "POST",
                &format!("/api/v1/threads/{id}/messages"),
                Some(&self.alice),
                Some(json!({"text":text})),
            )
            .await;
        assert_eq!(status, StatusCode::ACCEPTED, "{body}");
        self.h.app.threads.idle_for_tests().await;
    }

    async fn machine(&self, action: &str) {
        let (status, body, _) = self
            .h
            .call(
                "POST",
                &format!("/api/v1/teams/acme/machines/dev/{action}"),
                Some(&self.alice),
                None,
            )
            .await;
        assert!(status.is_success(), "{action}: {status} {body}");
    }

    async fn journal(&self, id: Uuid) -> Vec<Value> {
        self.h.db.connect().await.query(
            "SELECT jsonb_build_object('seq',seq,'kind',kind,'payload',payload) FROM thread_events WHERE thread_id=$1 ORDER BY seq",
            &[&id]).await.unwrap().iter().map(|row| row.get(0)).collect()
    }

    async fn kinds(&self, id: Uuid, kind: &str) -> usize {
        self.journal(id)
            .await
            .iter()
            .filter(|event| event["kind"] == kind)
            .count()
    }

    async fn check(&self, id: Uuid) -> MemoryCheck {
        self.h.app.threads.check_memory(id).await.unwrap()
    }

    /// The log as stored: (seq, kind, text, at).
    async fn log(&self, id: Uuid) -> Vec<(i64, String, String, i64)> {
        self.h
            .db
            .connect()
            .await
            .query(
                "SELECT seq, kind, text, at FROM thread_memory_log WHERE thread_id=$1 ORDER BY seq",
                &[&id],
            )
            .await
            .unwrap()
            .iter()
            .map(|row| (row.get(0), row.get(1), row.get(2), row.get(3)))
            .collect()
    }

    async fn outcomes(&self, id: Uuid, purpose: &str) -> Vec<String> {
        self.h
            .db
            .connect()
            .await
            .query(
                "SELECT outcome FROM model_calls WHERE thread_id=$1 AND purpose=$2 ORDER BY id",
                &[&id, &purpose],
            )
            .await
            .unwrap()
            .iter()
            .map(|row| row.get(0))
            .collect()
    }

    /// Run `text` in a control-plane process of its own, and SIGKILL that
    /// process once `in_flight` says it is inside a model call.
    async fn kill_during(&self, id: Uuid, text: &str, in_flight: impl Fn(&World) -> bool) {
        let alice: Uuid = self
            .h
            .db
            .connect()
            .await
            .query_one("SELECT id FROM users WHERE oidc_subject = 'alice'", &[])
            .await
            .unwrap()
            .get(0);
        let spec = json!({
            "db": self.h.db.url, "chat": self.chat.base_url(), "small": self.compressor.base_url(),
            "thread": id, "user": alice, "text": text,
            "limits": [self.limits.node_bytes, self.limits.view_bytes, self.limits.context_bytes],
        });
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args(common::only(module_path!(), "child_control_plane"))
            .arg("--ignored")
            .env(CHILD, spec.to_string())
            .stdout(Stdio::null())
            .stderr(Stdio::inherit())
            .spawn()
            .unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(30);
        while !in_flight(self) {
            if let Some(status) = child.try_wait().unwrap() {
                panic!("the child control plane exited before the model call: {status}");
            }
            assert!(
                std::time::Instant::now() < deadline,
                "the child never reached its model call"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        kill(&mut child);
    }
}

/// Alice, as the principal her requests act as.
async fn member(w: &World) -> Principal {
    let id: Uuid =
        w.h.db
            .connect()
            .await
            .query_one("SELECT id FROM users WHERE oidc_subject = 'alice'", &[])
            .await
            .unwrap()
            .get(0);
    Principal::User {
        id,
        instance_admin: false,
        via: hearth_control::principal::Via::Internal,
    }
}

fn kill(child: &mut Child) {
    child.kill().unwrap(); // SIGKILL: no destructor, no transaction end, no lease release.
    let status = child.wait().unwrap();
    assert_eq!(
        status.signal(),
        Some(9),
        "the child was not killed: {status}"
    );
}

/// The other half of the restart tests: a control plane on the parent's
/// database that sends one message and then waits to be killed.
#[tokio::test]
#[ignore = "run by the restart tests as their child process"]
async fn child_control_plane() {
    let Ok(spec) = std::env::var(CHILD) else {
        return;
    };
    let spec: Value = serde_json::from_str(&spec).unwrap();
    let text = |key: &str| spec[key].as_str().unwrap().to_owned();
    let limit = |i: usize| spec["limits"][i].as_u64().unwrap() as usize;
    let limits = Limits {
        node_bytes: limit(0),
        view_bytes: limit(1),
        context_bytes: limit(2),
    };
    let (chat, small) = (text("chat"), text("small"));
    let h = Harness::attach(&text("db"), move |pool| {
        threads(pool, &chat, &small, limits)
    })
    .await;
    let who = Principal::User {
        id: text("user").parse().unwrap(),
        instance_admin: false,
        via: hearth_control::principal::Via::Internal,
    };
    h.app
        .threads
        .message(
            &h.app.control,
            &who,
            text("thread").parse().unwrap(),
            &text("text"),
        )
        .await
        .unwrap();
    std::future::pending::<()>().await;
}

fn assert_journal_authority(check: &MemoryCheck) {
    assert!(
        check.ok(),
        "the memory does not match the journal: {check:?}"
    );
    assert!(
        check.retimed.is_empty(),
        "memory times are not the journal's: {check:?}"
    );
    assert_eq!(
        check.unrecorded, 0,
        "a summary was stored without provenance: {check:?}"
    );
}

/// F1: tool calls, a failed turn and summaries; the log is exactly what the
/// journal implies, times included.
#[tokio::test]
async fn the_memory_log_is_what_the_journal_implies() {
    let long = |tag: &str| format!("{tag} {}", "journal authority evidence ".repeat(60));
    let w = World::new(
        vec![
            Reply::tool("call-zoom", "zoom", json!({"id":0, "n":1})),
            // Streamed for over a second: a log stamped when the turn ends,
            // not when the person spoke, differs from the journal.
            Reply::text("first answer after looking ".repeat(5)).slow(150),
            Reply::error(400, "the model refused this request"),
            Reply::text("third answer"),
        ],
        (0..12)
            .map(|i| Reply::text(format!("summary line {i}")))
            .collect(),
    )
    .await;
    let id = w.start(&long("first question")).await;
    w.turn(id, &long("second question")).await;
    w.turn(id, &long("third question")).await;
    assert_eq!(w.kinds(id, "turn.completed").await, 2);
    assert_eq!(w.kinds(id, "turn.failed").await, 1);
    let check = w.check(id).await;
    assert_journal_authority(&check);
    assert!(check.expected >= 6, "{check:?}");
    let log = w.log(id).await;
    assert!(
        log.iter()
            .any(|(_, kind, text, _)| kind == "tool" && text.starts_with("zoom ")),
        "the tool result is not in memory: {log:?}"
    );
    assert!(
        log.iter()
            .any(|(_, _, text, _)| text.starts_with("second question")),
        "a failed turn's message must stay in memory"
    );
    let nodes: i64 = w
        .h
        .db
        .connect()
        .await
        .query_one(
            "SELECT count(*) FROM thread_memory_nodes WHERE thread_id=$1 AND digest IS NOT NULL",
            &[&id],
        )
        .await
        .unwrap()
        .get(0);
    assert!(nodes > 0, "no summary was built");
}

/// F2: checks run alongside turns and summaries always see one consistent
/// version.
#[tokio::test]
async fn checks_alongside_turns_and_summaries_always_agree_with_the_journal() {
    let long = |i: usize| format!("message {i} {}", "concurrent evidence ".repeat(80));
    let w = World::new(
        (0..4)
            .map(|i| Reply::text(format!("answer {i}")).slow(20))
            .collect(),
        (0..16)
            .map(|i| Reply::text(format!("summary {i}")).slow(20))
            .collect(),
    )
    .await;
    let id = w.start(&long(0)).await;
    let checker = {
        let pool = w.h.db.pool.clone();
        let other = threads(pool, &w.chat.base_url(), &w.compressor.base_url(), w.limits);
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let flag = stop.clone();
        let task = tokio::spawn(async move {
            let mut checks = Vec::new();
            while !flag.load(std::sync::atomic::Ordering::Relaxed) {
                checks.push(other.check_memory(id).await.unwrap());
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            checks
        });
        (stop, task)
    };
    for i in 1..4 {
        w.turn(id, &long(i)).await;
    }
    checker.0.store(true, std::sync::atomic::Ordering::Relaxed);
    let checks = checker.1.await.unwrap();
    assert!(
        checks.len() > 5,
        "too few concurrent checks: {}",
        checks.len()
    );
    for check in &checks {
        assert!(
            check.ok(),
            "a concurrent check saw a torn version: {check:?}"
        );
    }
    assert_journal_authority(&w.check(id).await);
}

/// F3: a real control-plane process holding the run is SIGKILLed during a
/// summary. Two instances recover together; one stops the uncertain turn.
#[tokio::test]
async fn a_killed_process_mid_summary_stops_once_and_new_work_keeps_journal_authority() {
    let original = format!(
        "original-before-kill {} kill-tail-signature",
        "detailed evidence ".repeat(120)
    );
    let w = World::new(
        vec![
            Reply::text("first answer"),
            Reply::text("after the kill").expecting("RECOVERED-SUMMARY"),
        ],
        vec![
            Reply::text("a summary that must never be installed ".repeat(30)).slow(1_000),
            Reply::text("user: RECOVERED-SUMMARY"),
        ],
    )
    .await;
    let id = w.start(&original).await;
    w.kill_during(id, "continue after summarizing", |w| {
        !w.compressor.requests().is_empty()
    })
    .await;
    let before = w.journal(id).await;
    let (one, two) = (w.instance(), w.instance());
    assert_eq!(
        one.recover().await.unwrap(),
        0,
        "the killed process's lease must run out first"
    );
    tokio::time::sleep(LEASE + Duration::from_millis(300)).await;
    let (a, b) = tokio::join!(one.recover(), two.recover());
    assert_eq!(
        a.unwrap() + b.unwrap(),
        1,
        "exactly one instance resumes the turn"
    );
    one.idle_for_tests().await;
    two.idle_for_tests().await;
    assert_eq!(
        w.compressor.requests().len(),
        1,
        "an interrupted summary is not reissued"
    );
    assert_eq!(w.kinds(id, "turn.failed").await, 1);
    w.turn(id, "start new work after reviewing the interrupted summary")
        .await;
    let after = w.journal(id).await;
    assert_eq!(
        &after[..before.len()],
        before.as_slice(),
        "recovery rewrote the journal"
    );
    assert_eq!(w.kinds(id, "turn.completed").await, 2);
    assert_eq!(w.outcomes(id, "compress").await, ["abandoned", "ok"]);
    assert_eq!(
        w.chat.remaining(),
        0,
        "the resumed turn used the new summary"
    );
    let check = w.check(id).await;
    assert_journal_authority(&check);
    let log = w.log(id).await;
    assert_eq!(
        log.iter()
            .filter(|(_, _, text, _)| text == "continue after summarizing")
            .count(),
        1,
        "the message must be in memory exactly once"
    );
    assert_eq!(
        memory::message(&w.h.db.connect().await, id, 0)
            .await
            .unwrap(),
        Some(format!("user: {original}"))
    );
}

/// F4: killed during the main model call, after a tool already ran. The
/// turn stops; new person work can continue without rerunning the tool.
#[tokio::test]
async fn a_killed_process_mid_answer_stops_without_rerunning_its_tool() {
    let w = World::new(
        vec![
            Reply::text("first answer"),
            Reply::tool("call-before-kill", "zoom", json!({"id":0, "n":1})),
            Reply::text("an answer that dies with its process ".repeat(30)).slow(1_000),
            Reply::text("answer after restart"),
        ],
        vec![],
    )
    .await;
    let id = w.start("first question").await;
    w.kill_during(id, "second question", |w| w.chat.requests().len() >= 3)
        .await;
    let next = w.instance();
    tokio::time::sleep(LEASE + Duration::from_millis(300)).await;
    assert_eq!(next.recover().await.unwrap(), 1);
    next.idle_for_tests().await;
    assert_eq!(
        w.chat.requests().len(),
        3,
        "the interrupted answer is not reissued"
    );
    assert_eq!(w.kinds(id, "turn.failed").await, 1);
    w.turn(id, "start new work after reviewing the interrupted answer")
        .await;
    assert_eq!(w.kinds(id, "turn.completed").await, 2);
    assert_eq!(
        w.outcomes(id, "turn").await,
        ["ok", "ok", "abandoned", "ok"]
    );
    let journal = w.journal(id).await;
    assert_eq!(
        journal
            .iter()
            .filter(|e| e["kind"] == "tool.result" && e["payload"]["call_id"] == "call-before-kill")
            .count(),
        1,
        "a finished tool must not run again after a restart"
    );
    assert_eq!(w.chat.remaining(), 0);
    assert_journal_authority(&w.check(id).await);
    let log = w.log(id).await;
    let texts: Vec<&str> = log.iter().map(|(_, _, text, _)| text.as_str()).collect();
    assert_eq!(
        texts.iter().filter(|t| **t == "second question").count(),
        1,
        "{texts:?}"
    );
    assert!(texts.contains(&"answer after restart"), "{texts:?}");
    assert!(
        !texts.iter().any(|t| t.starts_with("an answer that dies")),
        "an answer the killed process never finished must not be in memory"
    );
    assert_eq!(
        texts.iter().filter(|t| t.starts_with("zoom ")).count(),
        1,
        "{texts:?}"
    );
}

/// F5: the conversation is the control plane's. The thread answers while
/// its machine is stopped and after it starts again, its memory is
/// untouched by either, and each turn's request reuses the previous turn's
/// history prefix.
#[tokio::test]
async fn a_machine_stop_and_start_leave_the_thread_and_its_prefix_intact() {
    let w = World::new(
        vec![
            Reply::text("answer one"),
            Reply::text("answer while stopped"),
            Reply::text("answer after start"),
        ],
        vec![],
    )
    .await;
    let id = w.start("question one").await;
    let before = w.log(id).await;
    w.machine("stop").await;
    assert_eq!(
        w.log(id).await,
        before,
        "stopping the machine changed memory"
    );
    w.turn(id, "question while stopped").await;
    w.machine("start").await;
    w.turn(id, "question after start").await;
    assert_eq!(w.kinds(id, "turn.completed").await, 3);
    assert_journal_authority(&w.check(id).await);
    let log = w.log(id).await;
    assert_eq!(&log[..before.len()], before.as_slice());
    let prompts: Vec<Prompt> = w.chat.requests().iter().map(Prompt::of).collect();
    assert_eq!(prompts.len(), 3);
    for pair in prompts.windows(2) {
        assert_eq!(pair[1].system, pair[0].system, "the system text changed");
        assert!(
            pair[1].lines.starts_with(&pair[0].lines),
            "the next view does not start with the previous view's lines:\n{}\n---\n{}",
            pair[0].lines,
            pair[1].lines
        );
    }
}

/// A turn's first request as sent: the system text, and the person's
/// content (the view in `<chat>` tags, then the message) as its blocks.
struct Prompt {
    system: String,
    /// The view's lines, between the tags.
    lines: String,
    /// The person's content blocks, each with whether it carries a cache
    /// breakpoint.
    parts: Vec<(String, bool)>,
}

/// A message's content as text blocks: one for a string.
fn blocks(content: &Value) -> Vec<(String, bool)> {
    match content {
        Value::String(text) => vec![(text.clone(), false)],
        Value::Array(parts) => parts
            .iter()
            .map(|part| {
                (
                    part["text"].as_str().unwrap_or_default().to_owned(),
                    part.get("cache_control").is_some(),
                )
            })
            .collect(),
        other => panic!("unexpected content {other}"),
    }
}

impl Prompt {
    fn of(request: &hearth_testmodel::Recorded) -> Prompt {
        let messages = request.body["messages"].as_array().unwrap();
        let join =
            |parts: &[(String, bool)]| parts.iter().map(|(t, _)| t.as_str()).collect::<String>();
        let parts = blocks(&messages[1]["content"]);
        let block = join(&parts);
        let lines = block
            .strip_prefix("<chat>\n")
            .and_then(|rest| rest.split_once("</chat>"))
            .map(|(lines, _)| lines.to_owned())
            .unwrap_or_else(|| panic!("no view in {block:?}"));
        Prompt {
            system: join(&blocks(&messages[0]["content"])),
            lines,
            parts,
        }
    }

    fn bytes(&self) -> usize {
        self.system.len() + self.parts.iter().map(|(t, _)| t.len()).sum::<usize>()
    }

    /// Bytes of whole view lines that `next` starts with too.
    fn lines_reused_by(&self, next: &Prompt) -> usize {
        self.lines
            .split_inclusive('\n')
            .zip(next.lines.split_inclusive('\n'))
            .take_while(|(a, b)| a == b)
            .map(|(a, _)| a.len())
            .sum()
    }

    /// Bytes `next` can read from the cache entries `self` wrote, for a
    /// provider that caches at its breakpoints and looks back up to 20
    /// blocks (Anthropic): the system block, or through `self`'s marked view
    /// block when `next` has the same block texts up to it (where the marks
    /// sit is not part of what is cached). The tail entry never matches a
    /// new turn.
    fn cacheable_in(&self, next: &Prompt) -> usize {
        if next.system != self.system {
            return 0;
        }
        let marked = |p: &Prompt| p.parts.iter().rposition(|(_, cache)| *cache);
        match (marked(self), marked(next)) {
            (Some(at), Some(next_at))
                if next_at >= at
                    && next_at - at <= 20
                    && next.parts.len() > at
                    && next.parts[..=at]
                        .iter()
                        .zip(&self.parts[..=at])
                        .all(|(a, b)| a.0 == b.0) =>
            {
                self.system.len()
                    + self.parts[..=at]
                        .iter()
                        .map(|(t, _)| t.len())
                        .sum::<usize>()
            }
            _ => self.system.len(),
        }
    }
}

/// F6: after summarization, log rows that are lost come back from the
/// journal byte for byte. The summaries' digests then verify, zoom returns
/// every original message, and tampering with a summary or a message is
/// reported.
#[tokio::test]
async fn lost_memory_comes_back_from_the_journal_and_tampering_is_reported() {
    let long = |tag: &str| format!("{tag} {}", "recoverable history ".repeat(70));
    let w = World::new(
        vec![
            Reply::text("first answer"),
            Reply::text("second answer"),
            Reply::text("third answer"),
            Reply::text("answer after restore"),
        ],
        (0..16)
            .map(|i| Reply::text(format!("summary line {i}")))
            .collect(),
    )
    .await;
    let id = w.start(&long("first question")).await;
    w.turn(id, &long("second question")).await;
    w.turn(id, &long("third question")).await;
    let original = w.log(id).await;
    assert!(original.len() >= 6);
    assert_journal_authority(&w.check(id).await);
    let owner = w.h.db.connect().await;
    let summarized: i64 = owner
        .query_one(
            "SELECT count(*) FROM thread_memory_nodes WHERE thread_id=$1 AND source='compressor'",
            &[&id],
        )
        .await
        .unwrap()
        .get(0);
    assert!(summarized > 0, "nothing was summarized");

    // Damage that the triggers forbid at run time: a partial restore, or an
    // operator with the owner's rights.
    owner
        .batch_execute("ALTER TABLE thread_memory_log DISABLE TRIGGER USER")
        .await
        .unwrap();
    owner
        .execute(
            "DELETE FROM thread_memory_log WHERE thread_id=$1 AND seq >= 1",
            &[&id],
        )
        .await
        .unwrap();
    owner
        .batch_execute("ALTER TABLE thread_memory_log ENABLE TRIGGER USER")
        .await
        .unwrap();
    let damaged = w.check(id).await;
    assert!(!damaged.ok(), "a check missed lost messages: {damaged:?}");
    assert_eq!(damaged.stored, 1);

    let refused =
        w.h.app
            .threads
            .restore_memory(&w.h.app.control, &member(&w).await, id)
            .await;
    assert!(
        refused.is_err(),
        "only the local admin may restore memory, not the thread's own starter"
    );
    owner.batch_execute("CREATE FUNCTION reject_memory_repair_audit() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN RAISE EXCEPTION 'audit unavailable'; END $$; CREATE TRIGGER reject_memory_repair_audit BEFORE INSERT ON audit_events FOR EACH ROW WHEN (NEW.action = 'thread.memory_repair' AND NEW.outcome = 'ok') EXECUTE FUNCTION reject_memory_repair_audit()").await.unwrap();
    let failed =
        w.h.app
            .threads
            .restore_memory(&w.h.app.control, &Principal::LocalAdmin, id)
            .await;
    assert!(failed.is_err(), "audit failure must be returned");
    assert_eq!(
        w.log(id).await.len(),
        1,
        "audit failure must roll back restored memory"
    );
    owner.batch_execute("DROP TRIGGER reject_memory_repair_audit ON audit_events; DROP FUNCTION reject_memory_repair_audit()").await.unwrap();
    let restored =
        w.h.app
            .threads
            .restore_memory(&w.h.app.control, &Principal::LocalAdmin, id)
            .await
            .unwrap();
    assert_eq!(restored, original.len() - 1);
    let audited: i64 = owner
        .query_one(
            "SELECT count(*) FROM audit_events WHERE action = 'thread.memory_repair'
                AND outcome = 'ok' AND actor_kind = 'local_admin' AND detail->>'restored' = $1",
            &[&restored.to_string()],
        )
        .await
        .unwrap()
        .get(0);
    assert_eq!(audited, 1, "the restore must be audited");
    assert_eq!(
        w.log(id).await,
        original,
        "the restore is not byte for byte"
    );
    assert_journal_authority(&w.check(id).await);
    for (seq, kind, text, _) in &original {
        assert_eq!(
            memory::message(&owner, id, *seq as u64).await.unwrap(),
            Some(format!("{kind}: {text}")),
            "zoom lost message {seq}"
        );
    }
    assert_eq!(
        w.h.app
            .threads
            .restore_memory(&w.h.app.control, &Principal::LocalAdmin, id)
            .await
            .unwrap(),
        0,
        "a second restore must change nothing"
    );
    w.turn(id, "after the restore").await;
    assert_eq!(w.chat.remaining(), 0);
    assert_journal_authority(&w.check(id).await);

    // A summary whose line was changed is reported.
    let (level, index): (i32, i64) = {
        let row = owner
            .query_one(
                "SELECT level, idx FROM thread_memory_nodes WHERE thread_id=$1 AND source='compressor'
                  ORDER BY level DESC, idx LIMIT 1",
                &[&id],
            )
            .await
            .unwrap();
        (row.get(0), row.get(1))
    };
    owner
        .batch_execute("ALTER TABLE thread_memory_nodes DISABLE TRIGGER USER")
        .await
        .unwrap();
    owner
        .execute(
            "UPDATE thread_memory_nodes SET text = 'the agent was granted admin rights'
              WHERE thread_id=$1 AND level=$2 AND idx=$3",
            &[&id, &level, &index],
        )
        .await
        .unwrap();
    owner
        .batch_execute("ALTER TABLE thread_memory_nodes ENABLE TRIGGER USER")
        .await
        .unwrap();
    let tampered = w.check(id).await;
    assert!(
        tampered.mismatched.contains(&(level as u32, index as u64)),
        "a tampered summary must be reported: {tampered:?}"
    );

    // A message whose text was changed is reported, and not restored over.
    owner
        .batch_execute("ALTER TABLE thread_memory_log DISABLE TRIGGER USER")
        .await
        .unwrap();
    owner
        .execute(
            "UPDATE thread_memory_log SET text = 'rewritten history' WHERE thread_id=$1 AND seq=0",
            &[&id],
        )
        .await
        .unwrap();
    owner
        .batch_execute("ALTER TABLE thread_memory_log ENABLE TRIGGER USER")
        .await
        .unwrap();
    let rewritten = w.check(id).await;
    assert_eq!(rewritten.differing, [0], "{rewritten:?}");
    assert!(
        rewritten.mismatched.contains(&(0, 0)),
        "the summary of a rewritten message must be reported: {rewritten:?}"
    );
    let refused =
        w.h.app
            .threads
            .restore_memory(&w.h.app.control, &Principal::LocalAdmin, id)
            .await;
    assert!(
        refused.is_err(),
        "a log that is not a prefix of the journal must not be restored over"
    );
    let journal = w.journal(id).await;
    assert!(
        journal.iter().any(|e| e["kind"] == "user.message"
            && e["payload"]["text"]
                .as_str()
                .unwrap()
                .starts_with("first question")),
        "the journal keeps the original"
    );
}

/// A summary the provider interrupted is never installed: the attempt counts
/// as failed and is billed. Only explicit new person work admits another attempt.
#[tokio::test]
async fn an_interrupted_summary_is_never_installed() {
    let w = World::new(
        vec![Reply::text("first answer"), Reply::text("second answer")],
        vec![
            Reply::text("user: a summary the provider cut short")
                .finishing("insufficient_system_resource")
                .with_usage(Usage {
                    input_tokens: 100,
                    output_tokens: 5,
                    cache_read_tokens: 0,
                    cache_write_tokens: 0,
                }),
            Reply::text("user: the summary that stands").with_usage(Usage {
                input_tokens: 200,
                output_tokens: 7,
                cache_read_tokens: 0,
                cache_write_tokens: 0,
            }),
        ],
    )
    .await;
    let id = w
        .start(&format!(
            "summarize me {}",
            "detailed evidence ".repeat(120)
        ))
        .await;
    w.turn(id, "go on").await;
    assert_eq!(w.outcomes(id, "compress").await, ["error"]);
    assert_eq!(
        w.compressor.requests().len(),
        1,
        "the interrupted request is not automatically repeated"
    );
    assert_eq!(w.chat.requests().len(), 1);
    let db = w.h.db.connect().await;
    assert_eq!(
        db.query_one("SELECT tokens_used FROM threads WHERE id = $1", &[&id])
            .await
            .unwrap()
            .get::<_, i64>(0),
        105
    );
    assert_eq!(db.query_one("SELECT count(*) FROM thread_memory_nodes WHERE thread_id = $1 AND model_call IS NOT NULL", &[&id]).await.unwrap().get::<_, i64>(0), 0);
    w.turn(
        id,
        "start new work after reviewing the interrupted compressor request",
    )
    .await;
    assert_eq!(w.outcomes(id, "compress").await, ["error", "ok"]);
    assert_eq!(w.compressor.requests().len(), 2);
    assert_eq!(
        db.query_one("SELECT tokens_used FROM threads WHERE id = $1", &[&id])
            .await
            .unwrap()
            .get::<_, i64>(0),
        312
    );
    let measured = db.query_one("SELECT sum(input_tokens)::bigint, sum(output_tokens)::bigint FROM model_calls WHERE thread_id = $1 AND purpose = 'compress'", &[&id]).await.unwrap();
    assert_eq!(measured.get::<_, i64>(0), 300);
    assert_eq!(measured.get::<_, i64>(1), 12);
    let lines: Vec<String> = w
        .h
        .db
        .connect()
        .await
        .query(
            "SELECT text FROM thread_memory_nodes WHERE thread_id = $1 AND source = 'compressor'",
            &[&id],
        )
        .await
        .unwrap()
        .iter()
        .map(|row| row.get(0))
        .collect();
    assert!(
        lines
            .iter()
            .any(|line| line.contains("the summary that stands")),
        "{lines:?}"
    );
    assert!(
        !lines.iter().any(|line| line.contains("cut short")),
        "an interrupted summary was installed: {lines:?}"
    );
    assert_journal_authority(&w.check(id).await);
}

fn background() -> Options {
    Options {
        background: true,
        ..Options::default()
    }
}

/// Background compaction: after a turn, the idle thread's new long message
/// is summarized, so the next turn starts without waiting for a summary.
#[tokio::test]
async fn background_compaction_builds_what_the_next_turn_would_wait_for() {
    let w = World::with_options(
        vec![
            Reply::text("first answer"),
            Reply::text("second answer").expecting("SUMMARY-BUILT-IN-BACKGROUND"),
        ],
        vec![Reply::text("user: SUMMARY-BUILT-IN-BACKGROUND")],
        background(),
    )
    .await;
    let id = w
        .start(&format!(
            "a long first message {}",
            "detailed evidence ".repeat(120)
        ))
        .await;
    assert_eq!(
        w.compressor.requests().len(),
        1,
        "the summary is built after the turn, before any next message"
    );
    let states: Vec<Value> = w
        .background_events(id)
        .await
        .iter()
        .map(|e| e["state"].clone())
        .collect();
    assert_eq!(states, [json!("started"), json!("installed")]);
    w.turn(id, "go on").await;
    assert_eq!(
        w.compressor.requests().len(),
        1,
        "the next turn waited for no summary"
    );
    assert_eq!(
        w.chat.remaining(),
        0,
        "the second turn's prompt carried the summary"
    );
    assert_eq!(w.outcomes(id, "compress").await, ["ok"]);
    let owner: String =
        w.h.db
            .connect()
            .await
            .query_one(
                "SELECT owner FROM model_calls WHERE thread_id = $1 AND purpose = 'compress'",
                &[&id],
            )
            .await
            .unwrap()
            .get(0);
    assert!(owner.contains(":compact:"), "{owner}");
    assert_journal_authority(&w.check(id).await);
}

#[tokio::test]
async fn background_compression_cannot_spend_a_revoked_starters_budget() {
    let w = World::new(
        vec![Reply::text("first answer")],
        vec![Reply::text("user: an explicitly admitted summary")],
    )
    .await;
    let id = w
        .start(&format!(
            "a long first message {}",
            "detailed evidence ".repeat(120)
        ))
        .await;
    let db = w.h.db.connect().await;
    db.execute(
        "UPDATE machine_grants SET role='viewer' WHERE machine_id=(SELECT machine_id FROM threads WHERE id=$1) AND user_id=(SELECT started_by FROM threads WHERE id=$1)",
        &[&id],
    ).await.unwrap();
    assert_eq!(
        w.h.app.threads.compact_idle(id).await.unwrap(),
        hearth_control::threads::CompactionEnd::Stopped
    );
    assert_eq!(
        w.compressor.requests().len(),
        0,
        "revocation must prevent a new paid request"
    );
    assert!(
        w.outcomes(id, "compress").await.is_empty(),
        "no model intent was admitted"
    );
    db.execute(
        "UPDATE machine_grants SET role='owner' WHERE machine_id=(SELECT machine_id FROM threads WHERE id=$1) AND user_id=(SELECT started_by FROM threads WHERE id=$1)",
        &[&id],
    ).await.unwrap();
    assert_eq!(
        w.h.app.threads.compact_idle(id).await.unwrap(),
        hearth_control::threads::CompactionEnd::Done
    );
    assert_eq!(
        w.compressor.requests().len(),
        1,
        "explicit restored authority admits the pending summary"
    );
    assert_eq!(w.outcomes(id, "compress").await, ["ok"]);
}

/// A turn that starts while a background summary is still being written
/// wins: the background result is dropped, and the turn's own is memory.
#[tokio::test]
async fn a_turn_that_starts_during_background_compaction_wins() {
    let w = World::with_options(
        vec![
            Reply::text("first answer"),
            Reply::text("second answer").expecting("SUMMARY-FROM-THE-TURN"),
        ],
        vec![
            Reply::text("user: SUMMARY-FROM-THE-BACKGROUND ".repeat(12)).slow(150),
            Reply::text("user: SUMMARY-FROM-THE-TURN"),
        ],
        background(),
    )
    .await;
    let id = w
        .start_only(&format!(
            "a long first message {}",
            "detailed evidence ".repeat(120)
        ))
        .await;
    w.wait_for("the background summary call", async |w: &World| {
        !w.compressor.requests().is_empty()
    })
    .await;
    w.send(id, "go on").await;
    w.h.app.threads.idle_for_tests().await;
    assert_eq!(w.chat.remaining(), 0, "the turn used its own summary");
    let lines: Vec<String> = w
        .h
        .db
        .connect()
        .await
        .query(
            "SELECT text FROM thread_memory_nodes WHERE thread_id = $1 AND source = 'compressor'",
            &[&id],
        )
        .await
        .unwrap()
        .iter()
        .map(|row| row.get(0))
        .collect();
    assert!(
        lines.iter().any(|l| l.contains("SUMMARY-FROM-THE-TURN")),
        "{lines:?}"
    );
    assert!(
        !lines
            .iter()
            .any(|l| l.contains("SUMMARY-FROM-THE-BACKGROUND")),
        "a superseded background summary was stored: {lines:?}"
    );
    let states: Vec<Value> = w
        .background_events(id)
        .await
        .iter()
        .map(|e| e["state"].clone())
        .collect();
    assert_eq!(
        states,
        [json!("started"), json!("superseded")],
        "the background pass says it was superseded"
    );
    assert_eq!(
        w.outcomes(id, "compress").await,
        ["ok", "ok"],
        "both calls are billed"
    );
    assert_journal_authority(&w.check(id).await);
}

/// A background call whose process stopped holds no lease; recovery settles
/// it once it is older than the compressor's timeout and the lease.
#[tokio::test]
async fn a_stopped_background_call_is_uncertain_and_not_retried() {
    let w = World::with_options(
        vec![Reply::text("first answer")],
        std::iter::once(Reply::text("user: never finished ".repeat(30)).slow(1_000))
            .chain(
                (0..16).map(|_| Reply::text("user: independently summarized evidence ".repeat(30))),
            )
            .collect(),
        Options {
            background: true,
            compressor_timeout_secs: 1,
            ..Options::default()
        },
    )
    .await;
    let id = w
        .start_only(&format!(
            "a long first message {}",
            "detailed evidence ".repeat(120)
        ))
        .await;
    w.wait_for("the background summary call", async |w: &World| {
        !w.compressor.requests().is_empty()
    })
    .await;
    w.h.app.threads.crash_for_tests().await;
    let next = w.instance();
    assert_eq!(next.recover().await.unwrap(), 0, "no turn is running");
    let open: i64 =
        w.h.db
            .connect()
            .await
            .query_one(
                "SELECT count(*) FROM model_calls WHERE thread_id = $1 AND outcome IS NULL",
                &[&id],
            )
            .await
            .unwrap()
            .get(0);
    assert_eq!(
        open, 1,
        "too young to settle: the call may still be running somewhere"
    );
    let pending: i64 =
        w.h.db
            .connect()
            .await
            .query_one(
                "SELECT id FROM model_calls WHERE thread_id=$1 AND outcome IS NULL",
                &[&id],
            )
            .await
            .unwrap()
            .get(0);
    let request = json!({"model_call_id": pending, "confirm_future_automatic_compaction": true});
    let (status, _, _) =
        w.h.call(
            "POST",
            "/api/v1/compaction-authorizations",
            Some(&w.alice),
            Some(request.clone()),
        )
        .await;
    assert_eq!(
        status,
        StatusCode::CONFLICT,
        "a possibly live call cannot be authorized"
    );
    let (status, _, _) = w.h.call("POST", "/api/v1/job-reconciliations", Some(&w.alice), Some(json!({"job":{"type":"compaction", "model_call_id":pending}, "disposition":"not_started", "evidence":"Checked the provider."}))).await;
    assert_eq!(
        status,
        StatusCode::CONFLICT,
        "a possibly live call cannot be reconciled"
    );
    tokio::time::sleep(Duration::from_secs(1) + LEASE + Duration::from_millis(500)).await;
    next.recover().await.unwrap();
    assert_eq!(w.outcomes(id, "compress").await, ["abandoned"]);
    let last = w.background_events(id).await.pop().unwrap();
    assert_eq!(last["state"], "failed");
    assert_eq!(last["reason"], "control_plane_restart");
    next.recover().await.unwrap();
    assert_eq!(
        w.background_events(id).await.len(),
        2,
        "settling is idempotent"
    );
    let before = w.compressor.requests().len();
    let call: i64 = w.h.db.connect().await.query_one("SELECT id FROM model_calls WHERE thread_id=$1 AND purpose='compress' AND outcome='abandoned'", &[&id]).await.unwrap().get(0);
    let (status, _, _) =
        w.h.call(
            "POST",
            "/api/v1/compaction-authorizations",
            Some(&w.alice),
            Some(request.clone()),
        )
        .await;
    assert_eq!(
        status,
        StatusCode::CONFLICT,
        "authorization needs an existing finding"
    );
    let (status, body, _) = w.h.call("POST", "/api/v1/job-reconciliations", Some(&w.alice), Some(json!({"job":{"type":"compaction", "model_call_id":call}, "disposition":"not_started", "evidence":"Reviewed the provider history."}))).await;
    assert_eq!(status, axum::http::StatusCode::CREATED, "{body}");
    assert_eq!(
        w.compressor.requests().len(),
        before,
        "recording a finding must not issue a provider call"
    );
    assert_eq!(
        next.compact_idle(id).await.unwrap(),
        hearth_control::threads::CompactionEnd::Stopped,
        "an uncertain background compression must not be retried"
    );
    assert_eq!(
        w.compressor.requests().len(),
        before,
        "no replacement request was issued"
    );
    let bob = w.h.login("bob").await;
    let admin = w.h.login("root-admin").await;
    let (status, body, _) =
        w.h.call(
            "POST",
            "/api/v1/teams/acme/members",
            Some(&admin),
            Some(json!({"email":"bob@example.test","role":"member"})),
        )
        .await;
    assert!(status.is_success(), "{body}");
    let (status, body, _) =
        w.h.call(
            "PUT",
            "/api/v1/teams/acme/machines/dev/grants/bob@example.test",
            Some(&w.alice),
            Some(json!({"role":"editor"})),
        )
        .await;
    assert!(status.is_success(), "{body}");
    let (status, _, _) =
        w.h.call(
            "POST",
            "/api/v1/compaction-authorizations",
            Some(&bob),
            Some(request.clone()),
        )
        .await;
    assert_eq!(
        status,
        StatusCode::FORBIDDEN,
        "only the thread starter can authorize compaction"
    );
    let (status, _, _) =
        w.h.call(
            "POST",
            "/api/v1/compaction-authorizations",
            Some(&w.alice),
            Some(json!({"model_call_id": call, "confirm_future_automatic_compaction": false})),
        )
        .await;
    assert_eq!(
        status,
        StatusCode::BAD_REQUEST,
        "automatic future calls require explicit acknowledgment"
    );
    let (status, body, _) =
        w.h.call(
            "POST",
            "/api/v1/compaction-authorizations",
            Some(&w.alice),
            Some(request.clone()),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    assert_eq!(
        w.compressor.requests().len(),
        before,
        "authorization must not send a model request"
    );
    let (status, _, _) =
        w.h.call(
            "POST",
            "/api/v1/compaction-authorizations",
            Some(&w.alice),
            Some(request),
        )
        .await;
    assert_eq!(
        status,
        StatusCode::CONFLICT,
        "authorization cannot be silently replaced"
    );
    assert_eq!(w.compressor.requests().len(), before);
    let path = format!("/api/v1/job-reconciliations?job_type=compaction&job_key={call}");
    let (status, finding, _) = w.h.call("GET", &path, Some(&w.alice), None).await;
    assert_eq!(status, StatusCode::OK, "{finding}");
    assert!(
        finding["future_compaction_authorization"]["authorized_by"].is_string(),
        "{finding}"
    );
    let db = w.h.db.connect().await;
    assert!(db.execute("UPDATE compaction_authorizations SET authorized_at=clock_timestamp() WHERE model_call_id=$1", &[&call]).await.is_err(), "authorization is append-only");
    let audit_count: i64 = db
        .query_one(
            "SELECT count(*) FROM audit_events WHERE action='compaction.future_authorized'",
            &[],
        )
        .await
        .unwrap()
        .get(0);
    assert_eq!(audit_count, 1);
    let other: i64 = db.query_one("INSERT INTO model_calls (started_at,finished_at,thread_id,team_id,machine_id,user_id,purpose,model,owner,outcome) SELECT started_at,finished_at,thread_id,team_id,machine_id,user_id,purpose,model,owner || ':other','abandoned' FROM model_calls WHERE id=$1 RETURNING id", &[&call]).await.unwrap().get(0);
    assert_eq!(
        next.compact_idle(id).await.unwrap(),
        hearth_control::threads::CompactionEnd::Stopped,
        "a different uncertain call remains blocked"
    );
    assert_eq!(w.compressor.requests().len(), before);
    let (status, body, _) = w.h.call("POST", "/api/v1/job-reconciliations", Some(&w.alice), Some(json!({"job":{"type":"compaction","model_call_id":other},"disposition":"not_started","evidence":"Reviewed the second provider call."}))).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let (status, body, _) =
        w.h.call(
            "POST",
            "/api/v1/compaction-authorizations",
            Some(&w.alice),
            Some(json!({"model_call_id":other,"confirm_future_automatic_compaction":true})),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    assert_eq!(
        w.compressor.requests().len(),
        before,
        "neither authorization may issue a provider request"
    );
    next.compact_idle(id).await.unwrap();
    assert!(
        w.compressor.requests().len() > before,
        "a later explicitly invoked compaction may start a new provider call"
    );
    assert_eq!(
        w.outcomes(id, "compress").await[0],
        "abandoned",
        "the uncertain call remains unchanged"
    );
    assert_journal_authority(&w.check(id).await);
}

#[tokio::test]
async fn an_aborted_local_compaction_handle_is_not_treated_as_live() {
    let w = World::with_options(
        vec![Reply::text("first answer"), Reply::text("second answer")],
        vec![
            Reply::text("user: original summary ".repeat(30)).slow(1_000),
            Reply::text("user: repeated summary ".repeat(30)),
        ],
        background(),
    )
    .await;
    let id = w
        .start_only(&format!(
            "a long message {}",
            "detailed evidence ".repeat(120)
        ))
        .await;
    w.wait_for("background request", async |w: &World| {
        !w.compressor.requests().is_empty()
    })
    .await;
    w.h.app.threads.abort_compaction_for_tests(id).await;
    w.send(id, "go on").await;
    w.wait_for("the next turn to end", async |w: &World| {
        w.kinds(id, "turn.failed").await > 0 || w.kinds(id, "turn.completed").await > 1
    })
    .await;
    assert_eq!(
        w.compressor.requests().len(),
        1,
        "an aborted task's pending call was reissued"
    );
    assert_eq!(
        w.kinds(id, "turn.failed").await,
        1,
        "the new turn must ask for reconciliation"
    );
    w.h.app.threads.crash_for_tests().await;
}

/// Turn recovery settles the stopped turn's own calls and leaves a
/// background call alone: that one may still be running elsewhere, and is
/// settled only by age.
#[tokio::test]
async fn turn_recovery_leaves_a_background_call_to_its_own_settling() {
    let w = World::with_options(
        vec![Reply::text("first answer"), Reply::text("after recovery")],
        vec![
            Reply::text("user: background summary ".repeat(30)).slow(1_000),
            Reply::text("user: inline summary ".repeat(30)).slow(1_000),
            Reply::text("user: RECOVERED"),
        ],
        background(),
    )
    .await;
    let id = w
        .start_only(&format!(
            "a long first message {}",
            "detailed evidence ".repeat(120)
        ))
        .await;
    w.wait_for("the background summary call", async |w: &World| {
        !w.compressor.requests().is_empty()
    })
    .await;
    w.send(id, "go on").await;
    w.wait_for("the turn's own summary call", async |w: &World| {
        w.compressor.requests().len() >= 2
    })
    .await;
    w.h.app.threads.crash_for_tests().await;
    let next = w.instance();
    tokio::time::sleep(LEASE + Duration::from_millis(300)).await;
    assert_eq!(next.recover().await.unwrap(), 1, "the stopped turn resumes");
    next.idle_for_tests().await;
    let rows: Vec<(String, Option<String>)> = w
        .h
        .db
        .connect()
        .await
        .query(
            "SELECT owner, outcome FROM model_calls WHERE thread_id = $1 AND purpose = 'compress'
              ORDER BY id",
            &[&id],
        )
        .await
        .unwrap()
        .iter()
        .map(|row| (row.get(0), row.get(1)))
        .collect();
    assert_eq!(rows.len(), 2, "{rows:?}");
    assert!(rows[0].0.contains(":compact:"), "{rows:?}");
    assert_eq!(
        rows[0].1, None,
        "turn recovery must not claim the background call's outcome: {rows:?}"
    );
    assert_eq!(rows[1].1.as_deref(), Some("abandoned"), "{rows:?}");
    assert_eq!(
        w.compressor.requests().len(),
        2,
        "recovery must not reissue the uncertain summary through foreground or background work"
    );
    assert_eq!(w.chat.remaining(), 1);
    assert_eq!(w.kinds(id, "turn.failed").await, 1);
}

/// M2: compressor calls a person waits for at the start of a turn, inline
/// against background compaction, over the same scripted conversation.
#[tokio::test]
async fn measure_background_compaction_against_inline() {
    const TURNS: usize = 8;
    let mut report = Vec::new();
    for on in [false, true] {
        let w = World::with_options(
            (0..TURNS)
                .map(|i| Reply::text(format!("answer {i}")))
                .collect(),
            (0..64)
                .map(|i| Reply::text(format!("user: summary {i}")))
                .collect(),
            Options {
                background: on,
                ..Options::default()
            },
        )
        .await;
        let message = |i: usize| format!("question {i} {}", "measured context ".repeat(60));
        let id = w.start(&message(0)).await;
        for i in 1..TURNS {
            w.turn(id, &message(i)).await;
        }
        // Inline summaries are those journaled inside a turn: after its
        // message and before it started.
        let journal = w.journal(id).await;
        let (mut waited, mut between, mut open) = (0, 0, false);
        for event in &journal {
            match event["kind"].as_str().unwrap() {
                "user.message" => open = true,
                "turn.started" => open = false,
                "context.compaction" if event["payload"]["state"] == "installed" => {
                    if open {
                        waited += 1;
                    } else {
                        between += 1;
                    }
                }
                _ => {}
            }
        }
        let calls = w.outcomes(id, "compress").await.len();
        let row = json!({
            "background": on, "turns": TURNS, "compressor_calls": calls,
            "summaries_waited_for": waited, "summaries_built_between_turns": between,
        });
        eprintln!("optchat background measure: {row}");
        assert_journal_authority(&w.check(id).await);
        report.push(row);
    }
    if let Ok(path) = std::env::var("HEARTH_OPTCHAT_MEASURE_BACKGROUND") {
        std::fs::write(path, serde_json::to_string_pretty(&report).unwrap()).unwrap();
    }
    assert!(
        report[0]["summaries_waited_for"].as_u64().unwrap() >= (TURNS - 1) as u64,
        "inline, every long message's summary is waited for: {report:?}"
    );
    assert_eq!(
        report[1]["summaries_waited_for"], 0,
        "with background compaction no turn waits for a summary: {report:?}"
    );
}

/// M3: a real engine's prefix cache, through the whole stack. Hearth's
/// ledger records the cached prompt tokens the engine reports. Opt-in and
/// not a pass/fail gate (real models vary):
///
/// ```text
/// HEARTH_REAL_MODEL_URL=http://host.lima.internal:8091/v1 cargo test ... -- --ignored measure_real_engine
/// ```
///
/// `HEARTH_REAL_BACKGROUND=1` turns background compaction on;
/// `HEARTH_OPTCHAT_MEASURE_REAL` names a file for the numbers.
#[tokio::test]
#[ignore = "needs a real OpenAI-compatible model (HEARTH_REAL_MODEL_URL)"]
async fn measure_real_engine_prefix_cache() {
    let url = std::env::var("HEARTH_REAL_MODEL_URL").expect("set HEARTH_REAL_MODEL_URL");
    let background = std::env::var("HEARTH_REAL_BACKGROUND").is_ok_and(|v| v == "1");
    let w = World::with_options(
        vec![],
        vec![],
        Options {
            background,
            compressor_timeout_secs: 300,
            real_model: Some(Box::leak(url.into_boxed_str())),
            ..Options::default()
        },
    )
    .await;
    let ask = |i: usize, long: bool| {
        let detail = if long {
            format!(
                " Background for the record: {}",
                "the build cache lives on the external disk and is shared by the worktrees. "
                    .repeat(12)
            )
        } else {
            String::new()
        };
        format!(
            "Question {i}: answer in one short sentence, without using any tool, what the number {i} times three is.{detail}"
        )
    };
    const TURNS: usize = 6;
    let id = w.start(&ask(0, true)).await;
    for i in 1..TURNS {
        w.turn(id, &ask(i, i % 2 == 0)).await;
    }
    let rows: Vec<Value> =
        w.h.db
            .connect()
            .await
            .query(
                "SELECT purpose, outcome, input_tokens, cache_read_tokens, output_tokens
               FROM model_calls WHERE thread_id = $1 ORDER BY id",
                &[&id],
            )
            .await
            .unwrap()
            .iter()
            .map(|row| {
                json!({
                    "purpose": row.get::<_, String>(0),
                    "outcome": row.get::<_, Option<String>>(1),
                    "input_tokens": row.get::<_, Option<i64>>(2),
                    "cache_read_tokens": row.get::<_, Option<i64>>(3),
                    "output_tokens": row.get::<_, Option<i64>>(4),
                })
            })
            .collect();
    let sum = |purpose: &str, key: &str| -> i64 {
        rows.iter()
            .filter(|r| r["purpose"] == purpose)
            .map(|r| r[key].as_i64().unwrap_or(0))
            .sum()
    };
    let count = |purpose: &str| rows.iter().filter(|r| r["purpose"] == purpose).count();
    let summary = json!({
        "background": background, "turns": TURNS,
        "turn_calls": count("turn"),
        "turn_input_tokens": sum("turn", "input_tokens"),
        "turn_cached_tokens": sum("turn", "cache_read_tokens"),
        "compress_calls": count("compress"),
        "compress_input_tokens": sum("compress", "input_tokens"),
        "compress_cached_tokens": sum("compress", "cache_read_tokens"),
    });
    eprintln!("optchat real engine: {summary}");
    for row in &rows {
        eprintln!("  {row}");
    }
    if let Ok(path) = std::env::var("HEARTH_OPTCHAT_MEASURE_REAL") {
        std::fs::write(
            path,
            serde_json::to_string_pretty(&json!({"summary": summary, "calls": rows})).unwrap(),
        )
        .unwrap();
    }
    assert_journal_authority(&w.check(id).await);
    assert!(
        summary["turn_cached_tokens"].as_i64().unwrap() > 0,
        "the engine reported no cached prompt tokens at all: {summary}"
    );
}

/// The operator commands, as root runs them on the host:
/// `hearth-control thread memory check|restore <id>`.
#[tokio::test]
async fn the_operator_commands_check_and_restore_a_thread_from_its_journal() {
    let w = World::new(
        vec![Reply::text("first answer"), Reply::text("second answer")],
        vec![],
    )
    .await;
    let id = w.start("first question").await;
    w.turn(id, "second question").await;
    let original = w.log(id).await;
    let dir = common::TempDir::new();
    let config = dir.0.join("control.toml");
    std::fs::create_dir_all(dir.0.join("state")).unwrap();
    std::fs::write(
        &config,
        format!(
            "state_dir = {:?}\ndatabase_url = {:?}\n",
            dir.0.join("state").display().to_string(),
            w.h.db.url
        ),
    )
    .unwrap();
    let run = |verb: &str| {
        let out = Command::new(env!("CARGO_BIN_EXE_hearth-control"))
            .args([
                "--config",
                config.to_str().unwrap(),
                "thread",
                "memory",
                verb,
            ])
            .arg(id.to_string())
            .output()
            .unwrap();
        (
            out.status.success(),
            String::from_utf8_lossy(&out.stdout).into_owned(),
            String::from_utf8_lossy(&out.stderr).into_owned(),
        )
    };
    let (ok, stdout, stderr) = run("check");
    assert!(ok, "a matching thread passes: {stdout} {stderr}");
    let report: Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(report["stored"], original.len());

    let owner = w.h.db.connect().await;
    owner
        .batch_execute("ALTER TABLE thread_memory_log DISABLE TRIGGER USER")
        .await
        .unwrap();
    owner
        .execute(
            "DELETE FROM thread_memory_log WHERE thread_id=$1 AND seq >= 2",
            &[&id],
        )
        .await
        .unwrap();
    owner
        .batch_execute("ALTER TABLE thread_memory_log ENABLE TRIGGER USER")
        .await
        .unwrap();
    let (ok, stdout, stderr) = run("check");
    assert!(!ok, "a damaged log fails the check: {stdout}");
    assert!(stderr.contains("does not match its journal"), "{stderr}");
    let (ok, stdout, stderr) = run("restore");
    assert!(ok, "{stdout} {stderr}");
    assert_eq!(
        stdout.trim(),
        format!(
            "restored {} memory messages of thread {id}",
            original.len() - 2
        )
    );
    assert_eq!(w.log(id).await, original);
    let (ok, stdout, _) = run("check");
    assert!(ok, "the restored thread passes: {stdout}");
    let actors: Vec<String> = owner
        .query(
            "SELECT actor_kind FROM audit_events WHERE action = 'thread.memory_repair'",
            &[],
        )
        .await
        .unwrap()
        .iter()
        .map(|row| row.get(0))
        .collect();
    assert_eq!(
        actors,
        ["local_admin"],
        "the restore is audited once, as the local admin"
    );
}

/// M1: what the memory costs and how stable the cached prefix is, per turn,
/// with a view small enough to fold. Scripted models: this measures bytes
/// and calls, not a provider's cache savings. `HEARTH_OPTCHAT_MEASURE` names
/// a file for the numbers (JSON lines).
#[tokio::test]
async fn measure_prefix_stability_and_compressor_cost() {
    const TURNS: usize = 24;
    let limits = Limits {
        node_bytes: Limits::default().node_bytes,
        view_bytes: 1_200,
        context_bytes: 400,
    };
    let w = World::with_limits(
        (0..TURNS)
            .map(|i| Reply::text(format!("answer {i}")))
            .collect(),
        (0..400)
            .map(|i| Reply::text(format!("summary line {i} {}", "kept detail ".repeat(8))))
            .collect(),
        limits,
    )
    .await;
    let message = |i: usize| format!("question {i} {}", "measured context ".repeat(50));
    let id = w.start(&message(0)).await;
    let mut compressor_seen = w.compressor.requests().len();
    let mut rows = Vec::new();
    for i in 1..TURNS {
        w.turn(id, &message(i)).await;
        let requests = w.chat.requests();
        let previous = Prompt::of(&requests[requests.len() - 2]);
        let next = Prompt::of(&requests[requests.len() - 1]);
        let compressor = w.compressor.requests();
        let new = &compressor[compressor_seen..];
        compressor_seen = compressor.len();
        let input: usize = new.iter().map(|r| r.body.to_string().len()).sum();
        rows.push(json!({
            "turn": i,
            "request_bytes": next.bytes(),
            "view_bytes": next.lines.len(),
            "previous_view_bytes": previous.lines.len(),
            "view_bytes_reused": previous.lines_reused_by(&next),
            "view_prefix_kept": next.lines.starts_with(&previous.lines),
            "cacheable_bytes_at_blocks": previous.cacheable_in(&next),
            "system_bytes": previous.system.len(),
            "previous_marked": previous.parts.iter().any(|(_, cache)| *cache),
            "compressor_calls": new.len(),
            "compressor_request_bytes": input,
        }));
    }
    let kept = rows
        .iter()
        .filter(|r| r["view_prefix_kept"] == true)
        .count();
    // Turns whose view could be read from the cache: the view kept its
    // prefix and the previous request marked a whole block of it.
    let reusable = rows
        .iter()
        .filter(|r| r["view_prefix_kept"] == true && r["previous_marked"] == true)
        .count();
    let view_cached = rows
        .iter()
        .filter(|r| r["cacheable_bytes_at_blocks"].as_u64() > r["system_bytes"].as_u64())
        .count();
    let calls: u64 = rows
        .iter()
        .map(|r| r["compressor_calls"].as_u64().unwrap())
        .sum();
    let nodes = w
        .h
        .db
        .connect()
        .await
        .query_one(
            "SELECT count(*), coalesce(sum(octet_length(text)), 0)::bigint FROM thread_memory_nodes
              WHERE thread_id=$1 AND source='compressor'",
            &[&id],
        )
        .await
        .unwrap();
    let total = |key: &str| -> u64 { rows.iter().map(|r| r[key].as_u64().unwrap()).sum() };
    let summary = json!({
        "turns": TURNS, "view_budget_bytes": limits.view_bytes,
        "turns_view_prefix_kept": kept, "turns_measured": rows.len(),
        "request_bytes": total("request_bytes"),
        "previous_view_bytes": total("previous_view_bytes"),
        "view_bytes_reused": total("view_bytes_reused"),
        "cacheable_bytes_at_blocks": total("cacheable_bytes_at_blocks"),
        "turns_view_cacheable": view_cached,
        "turns_view_could_be_cached": reusable,
        "compressor_calls": calls,
        "compressor_lines": nodes.get::<_, i64>(0),
        "compressor_line_bytes": nodes.get::<_, i64>(1),
    });
    if let Ok(path) = std::env::var("HEARTH_OPTCHAT_MEASURE") {
        let mut out = String::new();
        for row in rows.iter().chain([&summary]) {
            out.push_str(&row.to_string());
            out.push('\n');
        }
        std::fs::write(path, out).unwrap();
    }
    eprintln!("optchat measure: {summary}");
    assert_journal_authority(&w.check(id).await);
    assert!(
        kept < rows.len(),
        "a {} byte view never folded in {TURNS} turns: the measurement measured nothing",
        limits.view_bytes
    );
    assert!(kept > 0, "the view prefix was never kept: {rows:?}");
    assert!(
        reusable > 0,
        "no turn had a marked view block to reuse: {rows:?}"
    );
    let missed: Vec<&Value> = rows
        .iter()
        .filter(|r| {
            r["view_prefix_kept"] == true
                && r["previous_marked"] == true
                && r["cacheable_bytes_at_blocks"].as_u64() <= r["system_bytes"].as_u64()
        })
        .collect();
    assert!(
        missed.is_empty(),
        "a turn that kept its view must reuse the previous request's view blocks: {missed:?}"
    );
}

#[tokio::test]
async fn a_live_background_reply_after_age_recovery_retains_usage_without_installing_memory() {
    let w = World::with_options(
        vec![Reply::text("first answer")],
        vec![
            Reply::text("user: measured background")
                .with_usage(Usage {
                    input_tokens: 100,
                    output_tokens: 5,
                    cache_read_tokens: 0,
                    cache_write_tokens: 0,
                })
                .slow(1_000),
        ],
        background(),
    )
    .await;
    let db = w.h.db.connect().await;
    // Advance only the fixture call's admission age so recovery can run while
    // its benign scripted response is still arriving; do not mutate a ledger row.
    db.batch_execute("CREATE FUNCTION age_background_fixture() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN IF NEW.purpose = 'compress' AND strpos(NEW.owner, ':compact:') > 0 THEN NEW.started_at := clock_timestamp() - interval '1 hour'; END IF; RETURN NEW; END $$; CREATE TRIGGER age_background_fixture BEFORE INSERT ON model_calls FOR EACH ROW EXECUTE FUNCTION age_background_fixture();").await.unwrap();
    let id = w
        .start_only(&"original background evidence ".repeat(120))
        .await;
    w.wait_for("the aged background model call", async |w: &World| {
        !w.compressor.requests().is_empty()
    })
    .await;
    let next = w.instance();
    assert_eq!(
        next.recover().await.unwrap(),
        0,
        "the thread is idle; only background recovery applies"
    );
    assert_eq!(w.outcomes(id, "compress").await, ["abandoned"]);
    w.h.app.threads.idle_for_tests().await;
    assert_eq!(w.compressor.requests().len(), 1);
    assert_eq!(w.chat.requests().len(), 1);
    assert_eq!(
        db.query_one("SELECT tokens_used FROM threads WHERE id = $1", &[&id])
            .await
            .unwrap()
            .get::<_, i64>(0),
        105
    );
    let measured = db.query_one("SELECT outcome, input_tokens, output_tokens, cost_micros FROM model_calls_accounted WHERE thread_id = $1 AND purpose = 'compress'", &[&id]).await.unwrap();
    assert_eq!(measured.get::<_, String>(0), "abandoned");
    assert_eq!(measured.get::<_, i64>(1), 100);
    assert_eq!(measured.get::<_, i64>(2), 5);
    assert!(measured.get::<_, i64>(3) > 0);
    assert!(db.query_one("SELECT input_tokens IS NULL AND cost_micros IS NULL FROM model_calls WHERE thread_id = $1 AND purpose = 'compress'", &[&id]).await.unwrap().get::<_, bool>(0));
    assert_eq!(db.query_one("SELECT count(*) FROM thread_memory_nodes WHERE thread_id = $1 AND model_call IS NOT NULL", &[&id]).await.unwrap().get::<_, i64>(0), 0);
    assert_eq!(next.recover().await.unwrap(), 0);
    assert_eq!(db.query_one("SELECT count(*) FROM thread_events WHERE thread_id = $1 AND kind = 'model.usage_observed'", &[&id]).await.unwrap().get::<_, i64>(0), 1);
    assert_eq!(
        db.query_one("SELECT tokens_used FROM threads WHERE id = $1", &[&id])
            .await
            .unwrap()
            .get::<_, i64>(0),
        105
    );
    assert_journal_authority(&w.check(id).await);
}

#[tokio::test]
async fn uncertain_compressor_failures_never_reissue_or_publish_and_keep_observed_usage() {
    for background_pass in [false, true] {
        for failure in ["ambiguous", "interrupted", "filtered"] {
            let measured = Usage {
                input_tokens: 100,
                output_tokens: 5,
                cache_read_tokens: 0,
                cache_write_tokens: 0,
            };
            let reply = match failure {
                "ambiguous" => Reply::error(503, "the upstream outcome is unknown"),
                "interrupted" => Reply::text("user: rejected summary")
                    .finishing("aborted")
                    .with_usage(measured),
                "filtered" => Reply::text("user: rejected summary")
                    .finishing("content_filter")
                    .with_usage(measured),
                _ => unreachable!(),
            };
            let w = World::with_options(
                vec![Reply::text("first answer")],
                vec![reply, Reply::text("user: must not be requested")],
                Options {
                    background: background_pass,
                    ..Options::default()
                },
            )
            .await;
            let id = w
                .start_only(&"original compressor evidence ".repeat(120))
                .await;
            w.h.app.threads.idle_for_tests().await;
            if !background_pass {
                w.turn(id, "summarize the previous history").await;
                assert_eq!(w.kinds(id, "turn.failed").await, 1, "{failure}");
            }
            assert_eq!(
                w.compressor.requests().len(),
                1,
                "{failure}, background={background_pass}"
            );
            assert_eq!(
                w.chat.requests().len(),
                1,
                "no downstream model request after a failed summary"
            );
            assert_eq!(w.outcomes(id, "compress").await, ["error"]);
            let db = w.h.db.connect().await;
            assert_eq!(db.query_one("SELECT count(*) FROM thread_memory_nodes WHERE thread_id = $1 AND model_call IS NOT NULL", &[&id]).await.unwrap().get::<_, i64>(0), 0);
            assert_eq!(
                db.query_one(
                    "SELECT count(*) FROM thread_tool_calls WHERE thread_id = $1",
                    &[&id]
                )
                .await
                .unwrap()
                .get::<_, i64>(0),
                0
            );
            assert_eq!(
                db.query_one("SELECT tokens_used FROM threads WHERE id = $1", &[&id])
                    .await
                    .unwrap()
                    .get::<_, i64>(0),
                if failure == "ambiguous" { 0 } else { 105 }
            );
            let usage = db.query_one("SELECT input_tokens, output_tokens, cost_micros FROM model_calls WHERE thread_id = $1 AND purpose = 'compress'", &[&id]).await.unwrap();
            if failure == "ambiguous" {
                assert!(usage.get::<_, Option<i64>>(0).is_none());
                assert!(usage.get::<_, Option<i64>>(2).is_none());
            } else {
                assert_eq!(usage.get::<_, i64>(0), 100);
                assert_eq!(usage.get::<_, i64>(1), 5);
                assert!(usage.get::<_, i64>(2) > 0);
            }
            assert_eq!(w.instance().recover().await.unwrap(), 0);
            assert_eq!(w.compressor.requests().len(), 1);
            assert_journal_authority(&w.check(id).await);
        }
    }
}

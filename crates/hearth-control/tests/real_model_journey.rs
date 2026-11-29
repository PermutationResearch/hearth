//! A person's journey through Hearth with a real model: the whole thread
//! loop (real Postgres, real SSH tools on a local sshd standing in for a
//! machine, the configured code tools) driven by a real OpenAI-compatible
//! model instead of a script. Opt-in and not a pass/fail gate: real models
//! vary, and the point is to see what happens.
//!
//! ```text
//! HEARTH_REAL_MODEL_URL=http://host.lima.internal:11434/v1 \
//! HEARTH_REAL_CHAT=qwen2.5:1.5b HEARTH_REAL_SMALL=qwen2.5:1.5b \
//! HEARTH_JOURNEY_OUT=/tmp/journey.jsonl cargo test ... -- --ignored --nocapture journey
//! ```
use crate::common;

use std::io::Write;
use std::time::{Duration, Instant};

use common::agent::{RealModels, World, world_real};
use serde_json::{Value, json};
use uuid::Uuid;

fn cut(text: &str, n: usize) -> String {
    text.chars().take(n).collect()
}

/// What a thread did, from its journal and ledger.
async fn report(w: &World, id: &str, scenario: &str, took: Duration) -> Value {
    let thread = w.thread(id).await;
    let events = w.events(id).await;
    let mut calls = Vec::new();
    let mut results = Vec::new();
    let mut texts = Vec::new();
    let mut ends = Vec::new();
    let mut verify = Vec::new();
    for (kind, p) in &events {
        match kind.as_str() {
            "assistant.message" => {
                for c in p["tool_calls"].as_array().cloned().unwrap_or_default() {
                    calls.push(json!({"name": c["name"], "arguments": c["arguments"]}));
                }
                if let Some(t) = p["text"].as_str().filter(|t| !t.trim().is_empty()) {
                    texts.push(cut(t, 400));
                }
            }
            "tool.result" => results.push(json!({
                "tool": p["tool"], "is_error": p["is_error"], "state": p["state"],
                "output": cut(p["output"].as_str().unwrap_or_default(), 300),
                "changes": p["changes"].as_array().map(|c| c.len()).unwrap_or(0),
                "unlisted": p["changes_unlisted"],
            })),
            k if k.starts_with("verify.") => verify.push(json!({"kind": k, "payload": p})),
            "turn.completed" | "turn.failed" | "turn.cancelled" | "turn.stopped" => {
                ends.push(json!({"kind": kind, "payload": p}))
            }
            _ => {}
        }
    }
    let ledger: Vec<Value> =
        w.h.db
            .connect()
            .await
            .query(
                "SELECT purpose, model, outcome, input_tokens, output_tokens, error,
                    extract(epoch FROM finished_at - started_at)::float8
               FROM model_calls WHERE thread_id = $1::text::uuid ORDER BY id",
                &[&id],
            )
            .await
            .unwrap()
            .iter()
            .map(|r| {
                json!({
                    "purpose": r.get::<_, String>(0), "model": r.get::<_, String>(1),
                    "outcome": r.get::<_, Option<String>>(2),
                    "input_tokens": r.get::<_, Option<i64>>(3),
                    "output_tokens": r.get::<_, Option<i64>>(4),
                    "error": r.get::<_, Option<String>>(5).map(|e| cut(&e, 300)),
                    "secs": r.get::<_, Option<f64>>(6),
                })
            })
            .collect();
    let out = json!({
        "scenario": scenario, "thread": id, "state": thread["state"], "model": thread["model"],
        "seconds": took.as_secs_f64(), "kinds": events.iter().map(|(k, _)| k.clone()).collect::<Vec<_>>(),
        "tool_calls": calls, "tool_results": results, "texts": texts, "verify": verify,
        "ends": ends, "ledger": ledger, "tokens_used": thread["tokens_used"],
    });
    eprintln!("journey {scenario}: {out:#}");
    if let Ok(path) = std::env::var("HEARTH_JOURNEY_OUT") {
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
            .unwrap();
        writeln!(file, "{out}").unwrap();
    }
    out
}

async fn run(w: &World, scenario: &str, message: &str, extra: Value) -> (String, Value) {
    let started = Instant::now();
    let id = w.start(message, extra).await;
    w.settled(&id).await;
    let out = report(w, &id, scenario, started.elapsed()).await;
    (id, out)
}

#[tokio::test]
#[ignore = "needs a real OpenAI-compatible model (HEARTH_REAL_MODEL_URL)"]
async fn journey() {
    let url = std::env::var("HEARTH_REAL_MODEL_URL").expect("set HEARTH_REAL_MODEL_URL");
    let chat = std::env::var("HEARTH_REAL_CHAT").unwrap_or_else(|_| "qwen2.5:1.5b".into());
    let small = std::env::var("HEARTH_REAL_SMALL").unwrap_or_else(|_| chat.clone());
    let w = world_real(
        RealModels {
            base_url: &url,
            chat: &chat,
            small: &small,
        },
        Duration::from_secs(120),
    )
    .await;
    let work = w.sshd.work();
    std::fs::write(work.join("scratch.txt"), "temporary\n").unwrap();
    std::fs::write(work.join("lib.txt"), "intro\ndef greet\n").unwrap();
    std::fs::write(work.join("main.txt"), "call greet and greet\n").unwrap();
    std::fs::write(work.join("prog.txt"), "let x = 1\nprint hello\nlet y = 2\n").unwrap();

    // 1. Build something and let the verify command decide.
    let (first, _) = run(
        &w,
        "build-and-verify",
        "Create a file hello.py in the current directory that prints exactly: hello from hearth. \
         Then run it with python3 to check it works, and tell me in one sentence.",
        json!({"mode": "auto", "verify": "python3 hello.py | grep -q 'hello from hearth'"}),
    )
    .await;

    // 2. Ask mode: a change waits for a person.
    let started = Instant::now();
    let asked = w
        .start(
            "Delete the file scratch.txt in the current directory.",
            json!({"mode": "ask"}),
        )
        .await;
    let waiting = w.settled(&asked).await;
    let pending: Vec<Value> = w
        .calls(&asked)
        .await
        .into_iter()
        .filter(|c| c["state"] == "pending_approval")
        .collect();
    eprintln!(
        "journey ask-mode: state {} pending {pending:?}",
        waiting["state"]
    );
    for call in &pending {
        let id = call["call_id"].as_str().unwrap();
        let status = w.decide(&w.alice.clone(), &asked, id, "approve").await;
        eprintln!("journey ask-mode: approve {id} -> {status}");
    }
    w.settled(&asked).await;
    let out = report(&w, &asked, "ask-mode", started.elapsed()).await;
    eprintln!(
        "journey ask-mode: scratch.txt exists after: {} (report state {})",
        work.join("scratch.txt").exists(),
        out["state"]
    );

    // 3. The language server, through the model.
    run(
        &w,
        "lsp-rename",
        "Use the lsp_rename tool to rename the symbol greet, which is defined on line 2 of lib.txt, \
         to welcome everywhere. Then tell me which files changed.",
        json!({"mode": "auto"}),
    )
    .await;
    eprintln!(
        "journey lsp-rename: lib.txt now {:?}, main.txt now {:?}",
        std::fs::read_to_string(work.join("lib.txt")).unwrap(),
        std::fs::read_to_string(work.join("main.txt")).unwrap()
    );

    // 4. The debugger, through the model.
    run(
        &w,
        "debug",
        "Use the debug tool to run the program prog.txt with a breakpoint on line 3 of prog.txt, \
         and tell me the value of x at that point.",
        json!({"mode": "auto"}),
    )
    .await;

    // 5. Switch the first thread to the other model; 6. resume the first.
    let started = Instant::now();
    let (status, next) = w
        .call(
            &w.alice.clone(),
            "POST",
            &format!("/api/v1/threads/{first}/successor"),
            Some(json!({"model": "small", "message": "Which file did you create earlier in this conversation, and what does it print?"})),
        )
        .await;
    eprintln!(
        "journey successor: POST -> {status} {}",
        cut(&next.to_string(), 300)
    );
    if status.is_success() {
        let sid = next["id"].as_str().unwrap().to_owned();
        w.settled(&sid).await;
        report(&w, &sid, "successor", started.elapsed()).await;
        let check =
            w.h.app
                .threads
                .check_memory(sid.parse::<Uuid>().unwrap())
                .await
                .unwrap();
        eprintln!("journey successor: memory check {check:?}");
    }
    let started = Instant::now();
    let (status, _) = w
        .call(
            &w.alice.clone(),
            "POST",
            &format!("/api/v1/threads/{first}/messages"),
            Some(json!({"text": "What exact command did you use to run it?"})),
        )
        .await;
    eprintln!("journey resume: POST -> {status}");
    w.settled(&first).await;
    report(&w, &first, "resume-predecessor", started.elapsed()).await;

    // 7. Cancel a long command.
    let started = Instant::now();
    let long = w
        .start(
            "Run the shell command `sleep 120` and then say done.",
            json!({"mode": "auto"}),
        )
        .await;
    for _ in 0..600 {
        if w.kinds(&long).await.iter().any(|k| k == "tool.started") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let (status, _) = w
        .call(
            &w.alice.clone(),
            "POST",
            &format!("/api/v1/threads/{long}/cancel"),
            None,
        )
        .await;
    eprintln!("journey cancel: POST -> {status}");
    w.settled(&long).await;
    report(&w, &long, "cancel", started.elapsed()).await;

    // 8. A small budget.
    run(
        &w,
        "budget",
        "List the files in the current directory, then show the contents of each .txt file one at a time.",
        json!({"mode": "auto", "token_budget": 6000}),
    )
    .await;

    // Every thread's memory still matches its journal.
    let ids: Vec<Uuid> =
        w.h.db
            .connect()
            .await
            .query("SELECT id FROM threads ORDER BY created_at", &[])
            .await
            .unwrap()
            .iter()
            .map(|r| r.get(0))
            .collect();
    for id in ids {
        let check = w.h.app.threads.check_memory(id).await.unwrap();
        eprintln!("journey memory {id}: ok={} {check:?}", check.ok());
    }
}

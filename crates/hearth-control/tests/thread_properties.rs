//! Properties of the thread runner on a real database, checked on random
//! sequences of turns run with scripted models (proptest). Each case is a
//! world with a fresh database, so the case counts are small;
//! `PROPTEST_CASES` raises them.
//!
//! - **Memory is a function of the journal.** Whatever turns ran (answered,
//!   failed, cancelled while running or while a call waited for approval, a
//!   call denied), and whatever model switches (successor threads) and
//!   resumed predecessors, every thread's stored memory log is what its
//!   journal implies (`Threads::check_memory`), and holds what the plan says:
//!   its predecessor's log as of the switch, then its own turns.
//! - **Budget admission.** For random budgets, raises and per-call usage, the
//!   runner makes exactly the calls a reference admission model makes (a
//!   call is refused once the chain's budget is spent, or when the prompt the
//!   thread's last call reported would pass it: for a successor's first call,
//!   its nearest predecessor's last call), and from the database alone:
//!   a thread's `tokens_used` is its own calls plus its successors', and a
//!   budget is passed by no more than its last call's output plus the part of
//!   that call's prompt it had not reserved.
use crate::common;

use std::collections::HashMap;
use std::time::Duration;

use axum::http::StatusCode;
use common::agent::{World, world_with};
use hearth_control::models::ModelKind;
use hearth_testmodel::{Reply, ScriptedModel, Usage};
use proptest::prelude::*;
use proptest::sample::Index;
use proptest::test_runner::{FileFailurePersistence, TestCaseError};
use serde_json::{Value, json};

const LEASE: Duration = Duration::from_secs(30);

/// `cases` unless `PROPTEST_CASES` says otherwise. A failure shrinks for a
/// while, each step a new world. Minimized failures are retained for replay.
fn config(cases: u32) -> ProptestConfig {
    ProptestConfig {
        cases: std::env::var("PROPTEST_CASES")
            .ok()
            .and_then(|n| n.parse().ok())
            .unwrap_or(cases),
        max_shrink_iters: 64,
        failure_persistence: Some(Box::new(FileFailurePersistence::Direct(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/thread_properties.proptest-regressions"
        )))),
        ..ProptestConfig::default()
    }
}

fn block_on<T>(test: impl Future<Output = T>) -> T {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(test)
}

/// The other configured model: switches alternate between the two.
fn other(model: &str) -> &'static str {
    if model == "chat" { "small" } else { "chat" }
}

fn server<'a>(w: &'a World, model: &str) -> &'a ScriptedModel {
    if model == "chat" {
        &w.chat
    } else {
        &w.compressor
    }
}

/// Turn `n`'s message; every reply scripted for the turn expects it.
fn message(n: usize) -> String {
    format!("[turn {n}] go on")
}

async fn send(w: &World, id: &str, text: &str) -> (StatusCode, Value) {
    w.call(
        &w.alice,
        "POST",
        &format!("/api/v1/threads/{id}/messages"),
        Some(json!({"text": text})),
    )
    .await
}

async fn switch(w: &World, id: &str, model: &str, text: &str) -> (StatusCode, Value) {
    w.call(
        &w.alice,
        "POST",
        &format!("/api/v1/threads/{id}/successor"),
        Some(json!({"model": model, "message": text})),
    )
    .await
}

async fn cancel(w: &World, id: &str) -> StatusCode {
    w.call(
        &w.alice,
        "POST",
        &format!("/api/v1/threads/{id}/cancel"),
        None,
    )
    .await
    .0
}

/// The kind of the thread's last turn end.
async fn last_end(w: &World, id: &str) -> Option<String> {
    w.kinds(id).await.into_iter().rev().find(|k| {
        matches!(
            k.as_str(),
            "turn.completed" | "turn.failed" | "turn.cancelled" | "turn.stopped"
        )
    })
}

// Memory is a function of the journal.

/// How a turn ends, after its calls of the `date` tool.
#[derive(Clone, Copy, Debug)]
enum End {
    /// The model answers.
    Answer,
    /// The provider refuses the call (HTTP 400, not retried): the turn fails.
    Refused,
    /// An empty reply cut off at the token limit: the turn fails.
    CutOff,
    /// A deploy waits for approval and the person cancels the turn.
    CancelWaiting,
    /// A deploy is denied, and the model answers.
    Denied,
    /// The person cancels while the model is still replying.
    CancelRunning,
}

#[derive(Clone, Copy, Debug)]
struct Turn {
    dates: usize,
    end: End,
}

#[derive(Clone, Debug)]
enum Op {
    /// A message to a thread so far, whether or not it has a successor (a
    /// predecessor resumed).
    Message(Index, Turn),
    /// Continue a thread so far on the other model.
    Switch(Index, Turn),
}

fn turn() -> impl Strategy<Value = Turn> {
    let end = prop_oneof![
        Just(End::Answer),
        Just(End::Refused),
        Just(End::CutOff),
        Just(End::CancelWaiting),
        Just(End::Denied),
        Just(End::CancelRunning),
    ];
    (0usize..3, end).prop_map(|(dates, end)| Turn { dates, end })
}

fn op() -> impl Strategy<Value = Op> {
    prop_oneof![
        (any::<Index>(), turn()).prop_map(|(at, turn)| Op::Message(at, turn)),
        (any::<Index>(), turn()).prop_map(|(at, turn)| Op::Switch(at, turn)),
    ]
}

fn deploy_id(n: usize) -> String {
    format!("t{n}-deploy")
}

/// What the model replies in turn `n`.
fn replies(n: usize, turn: Turn) -> Vec<Reply> {
    let deploy = || {
        Reply::text(format!("[turn {n}] deploying")).and_tool(
            deploy_id(n),
            "deploy",
            json!({"env": "prod"}),
        )
    };
    let mut out: Vec<Reply> = (0..turn.dates)
        .map(|i| {
            Reply::text(format!("[turn {n}] date {i}")).and_tool(
                format!("t{n}-date-{i}"),
                "date",
                json!({"id": 0}),
            )
        })
        .collect();
    match turn.end {
        End::Answer => out.push(Reply::text(format!("[turn {n}] answer"))),
        End::Refused => out.push(Reply::error(400, format!("[turn {n}] refused"))),
        End::CutOff => out.push(Reply::text("").truncated()),
        End::CancelWaiting => out.push(deploy()),
        End::Denied => {
            out.push(deploy());
            out.push(Reply::text(format!("[turn {n}] not deploying")));
        }
        // About a second of streaming; it is cancelled as soon as it is asked.
        End::CancelRunning => {
            out.push(Reply::text(format!("[turn {n}] {}", "slowly ".repeat(40))).slow(50))
        }
    }
    out.into_iter().map(|r| r.expecting(message(n))).collect()
}

/// What turn `n` leaves in memory: (kind, text), a tool's result by its
/// tool's name.
fn remembered(n: usize, turn: Turn) -> Vec<(String, String)> {
    let entry = |kind: &str, text: String| (kind.to_owned(), text);
    let mut out = vec![entry("user", message(n))];
    for i in 0..turn.dates {
        out.push(entry("talk", format!("[turn {n}] date {i}")));
        out.push(entry("tool", "date".into()));
    }
    match turn.end {
        End::Answer => out.push(entry("talk", format!("[turn {n}] answer"))),
        End::Refused | End::CutOff | End::CancelRunning => {}
        End::CancelWaiting => out.push(entry("talk", format!("[turn {n}] deploying"))),
        End::Denied => {
            out.push(entry("talk", format!("[turn {n}] deploying")));
            out.push(entry("tool", "deploy".into()));
            out.push(entry("talk", format!("[turn {n}] not deploying")));
        }
    }
    out
}

#[derive(Clone, Copy, Debug)]
enum How {
    Start,
    Message,
    Switch(usize),
}

/// Turn `n`, on the thread at position `on`.
struct Planned {
    n: usize,
    on: usize,
    how: How,
    turn: Turn,
}

/// Check one thread: its memory against its journal, and against the plan.
async fn memory_matches(
    w: &World,
    id: &str,
    want: &[(String, String)],
) -> Result<(), TestCaseError> {
    let check =
        w.h.app
            .threads
            .check_memory(id.parse().unwrap())
            .await
            .unwrap();
    prop_assert!(
        check.ok() && check.expected == check.stored && check.retimed.is_empty(),
        "thread {}: the memory is not what the journal implies: {:?}",
        id,
        check
    );
    let log: Vec<(String, String)> = w
        .h
        .db
        .connect()
        .await
        .query(
            "SELECT kind, text FROM thread_memory_log WHERE thread_id = $1::text::uuid ORDER BY seq",
            &[&id],
        )
        .await
        .unwrap()
        .iter()
        .map(|row| {
            let (kind, text): (String, String) = (row.get(0), row.get(1));
            let text = if kind == "tool" {
                text.split(' ').next().unwrap_or_default().to_owned()
            } else {
                text
            };
            (kind, text)
        })
        .collect();
    prop_assert_eq!(log, want.to_vec(), "thread {}", id);
    Ok(())
}

/// Run turn `p` to its end the way its plan says, and check how it ended.
async fn end_turn(
    w: &World,
    id: &str,
    p: &Planned,
    model: &str,
    asked: usize,
) -> Result<(), TestCaseError> {
    match p.turn.end {
        End::CancelWaiting | End::Denied => {
            let state = w.settled(id).await["state"].clone();
            prop_assert_eq!(state, "waiting_approval", "turn {}", p.n);
            let status = if matches!(p.turn.end, End::Denied) {
                w.decide(&w.alice, id, &deploy_id(p.n), "deny").await
            } else {
                cancel(w, id).await
            };
            prop_assert_eq!(status, StatusCode::ACCEPTED, "turn {}", p.n);
        }
        End::CancelRunning => {
            let calls = asked + p.turn.dates + 1;
            for _ in 0..500 {
                if server(w, model).requests().len() >= calls {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            prop_assert_eq!(server(w, model).requests().len(), calls, "turn {}", p.n);
            prop_assert_eq!(cancel(w, id).await, StatusCode::ACCEPTED, "turn {}", p.n);
        }
        End::Answer | End::Refused | End::CutOff => {}
    }
    let thread = w.settled(id).await;
    prop_assert_eq!(&thread["state"], "idle", "turn {}: {}", p.n, thread);
    let want = match p.turn.end {
        End::Answer | End::Denied => "turn.completed",
        End::Refused | End::CutOff => "turn.failed",
        End::CancelWaiting | End::CancelRunning => "turn.cancelled",
    };
    let ended = last_end(w, id).await;
    prop_assert_eq!(ended.as_deref(), Some(want), "turn {}", p.n);
    Ok(())
}

async fn memory_case(first: Turn, ops: Vec<Op>) -> Result<(), TestCaseError> {
    // Lay the plan out first: which thread each turn runs on, and so each
    // model's script, its turns' replies in order.
    let mut models = vec!["chat"];
    let mut plan = vec![Planned {
        n: 0,
        on: 0,
        how: How::Start,
        turn: first,
    }];
    for (n, op) in (1..).zip(ops) {
        plan.push(match op {
            Op::Message(at, turn) => Planned {
                n,
                on: at.index(models.len()),
                how: How::Message,
                turn,
            },
            Op::Switch(at, turn) => {
                let from = at.index(models.len());
                models.push(other(models[from]));
                Planned {
                    n,
                    on: models.len() - 1,
                    how: How::Switch(from),
                    turn,
                }
            }
        });
    }
    let mut scripts: HashMap<&str, Vec<Reply>> = HashMap::new();
    for p in &plan {
        scripts
            .entry(models[p.on])
            .or_default()
            .extend(replies(p.n, p.turn));
    }
    let w = world_with(
        scripts.remove("chat").unwrap_or_default(),
        scripts.remove("small").unwrap_or_default(),
        LEASE,
        ModelKind::OpenaiCompatible,
    )
    .await;

    let mut ids: Vec<String> = Vec::new();
    let mut memories: Vec<Vec<(String, String)>> = Vec::new();
    for p in &plan {
        let model = models[p.on];
        let asked = server(&w, model).requests().len();
        match p.how {
            How::Start => {
                ids.push(w.start(&message(p.n), json!({})).await);
                memories.push(Vec::new());
            }
            How::Message => {
                let (status, body) = send(&w, &ids[p.on], &message(p.n)).await;
                prop_assert_eq!(status, StatusCode::ACCEPTED, "turn {}: {}", p.n, body);
            }
            How::Switch(from) => {
                let (status, body) = switch(&w, &ids[from], model, &message(p.n)).await;
                prop_assert_eq!(status, StatusCode::CREATED, "turn {}: {}", p.n, body);
                ids.push(body["id"].as_str().unwrap().to_owned());
                memories.push(memories[from].clone());
            }
        }
        end_turn(&w, &ids[p.on], p, model, asked).await?;
        memories[p.on].extend(remembered(p.n, p.turn));
        // Every thread after every turn: a turn on one must not change another.
        for (id, want) in ids.iter().zip(&memories) {
            memory_matches(&w, id, want).await?;
        }
    }
    prop_assert_eq!(
        w.chat.remaining() + w.compressor.remaining(),
        0,
        "replies left unused"
    );
    Ok(())
}

proptest! {
    #![proptest_config(config(24))]
    #[test]
    fn memory_is_a_function_of_the_journal(
        first in turn(),
        ops in prop::collection::vec(op(), 1..6),
    ) {
        block_on(memory_case(first, ops))?;
    }
}

// Budget admission.

/// The most input and output tokens a scripted call reports. Every request's
/// estimate is far larger (tool definitions alone are thousands of tokens),
/// so the prompt a call reserves is the one the thread's last call reported.
const MOST_INPUT: u64 = 500;
const MOST_OUTPUT: u64 = 300;

/// A model call's reported (input, output) tokens.
type Spent = (u64, u64);

#[derive(Clone, Debug)]
enum Spend {
    /// A turn of these calls (`date` calls, then an answer) on a thread so far.
    Message(Index, Vec<Spent>),
    /// Continue a thread so far on the other model with such a turn.
    Switch(Index, Vec<Spent>),
    /// Raise a thread's budget by this much; one without a budget gets one,
    /// what it has used plus this.
    Raise(Index, i64),
}

fn calls() -> impl Strategy<Value = Vec<Spent>> {
    prop::collection::vec((0..=MOST_INPUT, 0..=MOST_OUTPUT), 1..=3)
}

fn spend() -> impl Strategy<Value = Spend> {
    prop_oneof![
        3 => (any::<Index>(), calls()).prop_map(|(at, calls)| Spend::Message(at, calls)),
        2 => (any::<Index>(), calls()).prop_map(|(at, calls)| Spend::Switch(at, calls)),
        1 => (any::<Index>(), 1i64..=1500).prop_map(|(at, by)| Spend::Raise(at, by)),
    ]
}

/// One thread as the reference model sees it.
#[derive(Clone, Debug, PartialEq)]
struct Account {
    up: Option<usize>,
    model: &'static str,
    budget: Option<i64>,
    used: i64,
    waiting: bool,
    /// The prompt its last call reported.
    last_prompt: Option<i64>,
}

/// The reference admission model: a call is made unless a budget on the
/// thread or up its chain is spent, or would be passed by the prompt the
/// thread's last call reported (a successor without a call yet: its nearest
/// predecessor's last call); its usage counts on the whole chain.
#[derive(Clone, Debug, Default)]
struct Admission {
    threads: Vec<Account>,
    /// (thread, input, output) of each call made, in order.
    calls: Vec<(usize, u64, u64)>,
}

impl Admission {
    fn chain(&self, mut at: usize) -> Vec<usize> {
        let mut out = vec![at];
        while let Some(up) = self.threads[at].up {
            out.push(up);
            at = up;
        }
        out
    }

    fn refuses(&self, at: usize, next: i64) -> bool {
        self.chain(at).into_iter().any(|a| {
            let a = &self.threads[a];
            a.budget
                .is_some_and(|budget| a.used >= budget || a.used + next > budget)
        })
    }

    /// Run a turn; the calls it makes, in order.
    /// What a call on `at` reserves: the prompt its last call reported, or
    /// for a successor's first call its nearest predecessor's; else 0.
    fn reserved(&self, at: usize) -> i64 {
        self.chain(at)
            .into_iter()
            .find_map(|a| self.threads[a].last_prompt)
            .unwrap_or(0)
    }

    fn turn(&mut self, at: usize, calls: &[Spent]) -> Vec<Spent> {
        let mut made = Vec::new();
        for &(input, output) in calls {
            if self.refuses(at, self.reserved(at)) {
                self.threads[at].waiting = true;
                break;
            }
            for a in self.chain(at) {
                self.threads[a].used += (input + output) as i64;
            }
            self.threads[at].last_prompt = Some(input as i64);
            self.calls.push((at, input, output));
            made.push((input, output));
        }
        made
    }
}

/// One step of a budget case as it will run, and what the model expects
/// after it.
struct Step {
    n: usize,
    act: Act,
    want: StatusCode,
    after: Admission,
}

enum Act {
    Start(i64),
    Message(usize),
    Switch(usize),
    Raise(usize, i64),
}

/// Turn `n`'s replies for the calls it makes out of `planned`: `date` calls,
/// the last planned one an answer.
fn spent_replies(n: usize, planned: usize, made: &[Spent]) -> Vec<Reply> {
    made.iter()
        .enumerate()
        .map(|(i, &(input, output))| {
            let reply = if i + 1 == planned {
                Reply::text(format!("[turn {n}] answer"))
            } else {
                Reply::tool(format!("t{n}-date-{i}"), "date", json!({"id": 0}))
            };
            reply
                .with_usage(Usage {
                    input_tokens: input,
                    output_tokens: output,
                    ..Usage::default()
                })
                .expecting(message(n))
        })
        .collect()
}

/// The budget invariants that need only the database: (thread position,
/// input, output) of each turn call in order, and each thread's
/// (predecessor position, budget, tokens used).
fn budget_invariants(
    ledger: &[(usize, i64, i64)],
    threads: &[(Option<usize>, Option<i64>, i64)],
) -> Result<(), TestCaseError> {
    let under = |a: usize, mut t: usize| loop {
        if t == a {
            return true;
        }
        match threads[t].0 {
            Some(up) => t = up,
            None => return false,
        }
    };
    for (a, &(_, budget, used)) in threads.iter().enumerate() {
        // A thread's usage is its own calls and its successors'.
        let spent: i64 = ledger
            .iter()
            .filter(|(t, ..)| under(a, *t))
            .map(|(_, i, o)| i + o)
            .sum();
        prop_assert_eq!(used, spent, "thread {}'s tokens_used", a);
        let Some(budget) = budget else { continue };
        if used <= budget {
            continue;
        }
        // Past the budget, by no more than its last call's output and the
        // prompt that call had not reserved (its thread's previous prompt, or
        // for a successor's first call its nearest predecessor's).
        let last = ledger.iter().rposition(|(t, ..)| under(a, *t)).unwrap();
        let (t, input, output) = ledger[last];
        let mut reserved = 0;
        let mut on = Some(t);
        while let Some(u) = on {
            if let Some((_, i, _)) = ledger[..last].iter().rev().find(|(v, ..)| *v == u) {
                reserved = *i;
                break;
            }
            on = threads[u].0;
        }
        prop_assert!(
            used - budget <= (input - reserved).max(0) + output,
            "thread {} used {} of {}; its last call (thread {}) reported {} in, {} out, after reserving {}",
            a,
            used,
            budget,
            t,
            input,
            output,
            reserved
        );
    }
    Ok(())
}

async fn budget_case(budget: i64, first: Vec<Spent>, ops: Vec<Spend>) -> Result<(), TestCaseError> {
    // Run the reference model over the plan first: the calls it makes are
    // the models' scripts.
    let mut model = Admission::default();
    let mut scripts: HashMap<&str, Vec<Reply>> = HashMap::new();
    let mut steps = Vec::new();
    model.threads.push(Account {
        up: None,
        model: "chat",
        budget: Some(budget),
        used: 0,
        waiting: false,
        last_prompt: None,
    });
    let made = model.turn(0, &first);
    scripts
        .entry("chat")
        .or_default()
        .extend(spent_replies(0, first.len(), &made));
    steps.push(Step {
        n: 0,
        act: Act::Start(budget),
        want: StatusCode::CREATED,
        after: model.clone(),
    });
    for (n, op) in (1..).zip(ops) {
        let (act, want) = match op {
            Spend::Message(at, calls) => {
                let at = at.index(model.threads.len());
                if model.threads[at].waiting {
                    (Act::Message(at), StatusCode::CONFLICT)
                } else {
                    let made = model.turn(at, &calls);
                    scripts
                        .entry(model.threads[at].model)
                        .or_default()
                        .extend(spent_replies(n, calls.len(), &made));
                    (Act::Message(at), StatusCode::ACCEPTED)
                }
            }
            Spend::Switch(at, calls) => {
                let from = at.index(model.threads.len());
                if model.threads[from].waiting {
                    (Act::Switch(from), StatusCode::CONFLICT)
                } else {
                    let to = other(model.threads[from].model);
                    model.threads.push(Account {
                        up: Some(from),
                        model: to,
                        budget: None,
                        used: 0,
                        waiting: false,
                        last_prompt: None,
                    });
                    let made = model.turn(model.threads.len() - 1, &calls);
                    scripts
                        .entry(to)
                        .or_default()
                        .extend(spent_replies(n, calls.len(), &made));
                    (Act::Switch(from), StatusCode::CREATED)
                }
            }
            Spend::Raise(at, by) => {
                let at = at.index(model.threads.len());
                let thread = &mut model.threads[at];
                let raised = thread.budget.unwrap_or(thread.used) + by;
                thread.budget = Some(raised);
                thread.waiting = false;
                (Act::Raise(at, raised), StatusCode::OK)
            }
        };
        steps.push(Step {
            n,
            act,
            want,
            after: model.clone(),
        });
    }
    let w = world_with(
        scripts.remove("chat").unwrap_or_default(),
        scripts.remove("small").unwrap_or_default(),
        LEASE,
        ModelKind::OpenaiCompatible,
    )
    .await;

    let mut ids: Vec<String> = Vec::new();
    for step in &steps {
        let (status, body) = match step.act {
            Act::Start(budget) => {
                let id = w
                    .start(&message(step.n), json!({"token_budget": budget}))
                    .await;
                ids.push(id);
                (StatusCode::CREATED, Value::Null)
            }
            Act::Message(at) => send(&w, &ids[at], &message(step.n)).await,
            Act::Switch(from) => {
                let to = other(step.after.threads[from].model);
                let (status, body) = switch(&w, &ids[from], to, &message(step.n)).await;
                if status == StatusCode::CREATED {
                    ids.push(body["id"].as_str().unwrap().to_owned());
                }
                (status, body)
            }
            Act::Raise(at, budget) => {
                w.call(
                    &w.alice,
                    "PATCH",
                    &format!("/api/v1/threads/{}", ids[at]),
                    Some(json!({"token_budget": budget})),
                )
                .await
            }
        };
        prop_assert_eq!(status, step.want, "step {}: {}", step.n, body);
        w.h.app.threads.idle_for_tests().await;

        // The runner made the model's calls, in order, all of them answered.
        // A call the model would not make finds the script used up: an error.
        let position: HashMap<&str, usize> = ids
            .iter()
            .enumerate()
            .map(|(i, id)| (id.as_str(), i))
            .collect();
        let made: Vec<(usize, i64, i64, String)> =
            w.h.db
                .connect()
                .await
                .query(
                    "SELECT thread_id::text, coalesce(input_tokens, 0), coalesce(output_tokens, 0),
                        coalesce(outcome, 'open')
                   FROM model_calls WHERE purpose = 'turn' ORDER BY id",
                    &[],
                )
                .await
                .unwrap()
                .iter()
                .map(|row| {
                    let thread: &str = row.get(0);
                    (position[thread], row.get(1), row.get(2), row.get(3))
                })
                .collect();
        let want: Vec<(usize, i64, i64, String)> = step
            .after
            .calls
            .iter()
            .map(|&(t, i, o)| (t, i as i64, o as i64, "ok".to_owned()))
            .collect();
        prop_assert_eq!(
            &made,
            &want,
            "step {}: the calls made (thread, input, output, outcome)",
            step.n
        );
        let ledger: Vec<(usize, i64, i64)> = made.iter().map(|&(t, i, o, _)| (t, i, o)).collect();

        // Each thread's budget, usage and state are the model's.
        let mut threads = Vec::new();
        for (at, id) in ids.iter().enumerate() {
            let thread = w.thread(id).await;
            let want = &step.after.threads[at];
            let up = thread["predecessor_thread_id"]
                .as_str()
                .map(|up| position[up]);
            prop_assert_eq!(up, want.up, "step {}: thread {}'s predecessor", step.n, at);
            let state = if want.waiting {
                "waiting_budget"
            } else {
                "idle"
            };
            prop_assert_eq!(
                &thread["state"],
                state,
                "step {}: thread {}: {}",
                step.n,
                at,
                thread
            );
            prop_assert_eq!(
                (
                    thread["token_budget"].as_i64(),
                    thread["tokens_used"].as_i64()
                ),
                (want.budget, Some(want.used)),
                "step {}: thread {}'s budget and usage",
                step.n,
                at
            );
            threads.push((up, want.budget, want.used));
        }
        budget_invariants(&ledger, &threads)?;
    }
    // The model's reservations assume every request's estimate is larger
    // than any prompt a call reports.
    for id in &ids {
        for (kind, payload) in w.events(id).await {
            if kind == "context.request" {
                let estimate = payload["input_estimate"].as_u64().unwrap();
                prop_assert!(estimate > MOST_INPUT, "an estimate of {} tokens", estimate);
            }
        }
    }
    prop_assert_eq!(
        w.chat.remaining() + w.compressor.remaining(),
        0,
        "replies left unused"
    );
    Ok(())
}

proptest! {
    #![proptest_config(config(32))]
    #[test]
    fn budget_admission_is_the_reference_model_and_its_bound_holds(
        budget in 1i64..=3000,
        first in calls(),
        ops in prop::collection::vec(spend(), 0..6),
    ) {
        block_on(budget_case(budget, first, ops))?;
    }
}
